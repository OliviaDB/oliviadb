<!-- SPDX-License-Identifier: Apache-2.0 -->
# 4. Write a schema

A schema is one `.olv` file: the aggregates (what the data is), indexes, and the profiles
(who may do what with it). Every construct of the language, with examples, is in [the schema
language](schema-language.md) (the specification: [schemas](spec/schema.md)); this page writes
a small bank, deploys it, and changes it.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/schemas.svg"

<figcaption>Deploying a schema, and changing it later through a plan</figcaption>
</figure>

## The schema

<!-- test: start/bank.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  name:   string(80)
  branch: string(4)

  child Account [number: string(20)] unique {
    currency: string(3)
    balance:  decimal(18,2)
    status:   enum { open = "O", closed = "C" }

    child Entry [posted: timestamp desc, seq: int32] unique {   // newest first
      amount: decimal(18,2)
      memo:   text
    }
  }
}

index account_by_number on Customer/Account(number) unique

profile app for service "app" {
  consistency strong

  get    Customer/{id}/**
  list   Customer limit 100
  list   Customer/{id}/Account
  range  Customer/{id}/Account/{n}/Entry by posted limit 100
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Entry
  update Customer/{id}/Account/{n}  fields(balance, status)
  lookup account_by_number -> Customer
}
```

What each part says:

* `aggregate Customer`: the root type and its key; typed fields ([field numbers](#field-numbers)
  are kept for you); `child` types with their own keys. `Entry` has a
  two-part key whose first part sorts newest first.
* `index`: an entry per account by its number, kept in the same transaction as the account
  (add `async` for one written after the commit).
* `profile app for service "app"`: what the principal `app` may do. Each grant is a verb and
  a path: `get Customer/{id}/**` reads a customer and everything under it,
  `update ... fields(balance, status)` changes only those fields, `lookup` uses the index.
  Anything not granted is refused (403). Profiles can also hide fields (`except`), mask them
  (`mask Customer.tax_id partial(4)`), restrict rows (`rows Customer where branch =
  $user.branch`) and allow reads as of a version (`consistency strong, as_of allowed`);
  the fuller example is the specification's
  [`bank.olv`](https://github.com/OliviaDB/oliviadb-spec/blob/main/schema/examples/bank.olv).

**Where a grant's path ends.** A verb that acts on one node ends with a key, `{name}` or `*`; a verb
that acts on the nodes of a type ends with the type. For an order line, two levels below the
customer:

| Verbs | The path ends with | For a line of an order |
|---|---|---|
| `get`, `update`, `delete` | a key (or `**`, everything below) | `update Customer/{id}/Order/{no}/Line/{line}` |
| `list`, `insert`, `range` | a type | `insert Customer/{id}/Order/{no}/Line` |

`update Customer/{id}/Order/{no}/Line` is refused: `update names one node: end the path with a key
({name} or *)`. The Python, TypeScript, Java and Rust libraries refuse it when they write the schema
from your classes, with the same words the server uses. `lookup` names an index and `search` an
aggregate, not a path.

### Field numbers

A field is identified in stored data by a number, as a tag is in Protocol Buffers; the name is
only what code and profiles call it. You do not write the numbers. A generated **lock file**
next to the schema (`bank.olv`, `bank.lock`) keeps them: each is assigned once and never used
again in that type.

```sh
oliviadb schema lock bank.olv           # write or update bank.lock
git add bank.olv bank.lock              # commit them together
```

`schema apply` and `oliviadb dev` write the lock too. `oliviadb schema check` warns when it is
missing, behind the schema, or ignored by git (many `.gitignore` files exclude `*.lock`: add
`!bank.lock`).

* **Storage.** A record stores each value under its field's number, and every stored
  version records the layout it was written with. Reads match fields by number.
* **Order** of the lines in the file does not matter.
* **Adding** a field: add the line. Records written before it read it as its type's default:
  empty text, zero, `false`, the first value of an `enum`.
* **Renaming** a field: say so, `full_name: string(80) renamed from name`. The field keeps its
  number and its data (profiles that name it must use the new name). The line may stay in the
  file for ever; a field renamed twice lists both (`renamed from b renamed from a`), so that a
  store still on the first name is followed. Records stored before the change need no rewrite:
  reads, writes, queries, lookups and indexes see them under the new name. The change stream
  shows a version under the names it was written with. See
  [upgrading to 0.7.1](upgrade-0.7.1.md#records-stored-before-a-field-was-renamed-or-removed).
* **Removing** a field: delete the line. Its number is retired (a field a profile still grants
  cannot be removed). When the same change adds a field to the same type, `plan` and `apply`
  cannot tell a removal from a rename and refuse: write `renamed from OLD` on the new field, or
  `removed OLD` in the type's body if the old data is to go.
* **Keys** (`[number: string(20)]`) have no number: they are part of the record's path key,
  not fields, and cannot change by a schema change.
* **Typed clients** generated by `oliviadb codegen` read records of older layouts by these
  numbers ([typed clients](typed-clients.md)). Generation needs the lock and refuses to guess.

**Merge conflicts.** Two branches that each add a field to one type both claim the next number,
so the merge of `bank.lock` conflicts. Keep both lines and give the second one the next free
number. Do not drop a line, and do not resolve it by taking one side: the dropped field's
number would be given again. A lock that still has conflict markers, or a number twice, is
refused.

**Without a lock file** (a server given only the `.olv`, for example from a ConfigMap or a
read-only file system) the server takes the numbers of the fields from the schema it has
already deployed, by name, and records the numbers of new ones there. It says so in its log.
To get the lock of a store back: `oliviadb schema lock bank.olv --against STORE`.

**A schema written with numbers** (`1 name: string(80)`, the form before 0.7) stays valid and
needs no change. To move it to the new form:

```sh
oliviadb schema fmt --write bank.olv
```

The numbers move from the file into `bank.lock`: no number changes, no stored byte changes, and
`schema plan` against the old file shows no change. `fmt` writes the file in its canonical
layout, which drops comments. For a commented file, run `oliviadb schema lock bank.olv` while the
numbers are still in it, delete them by hand, and check `schema plan` against the old file.

The rules are the specification's [field numbers](spec/schema.md#422-field-numbers) and
[schema evolution](spec/schema.md#45-schema-evolution-checks).

## Check it and deploy it

`oliviadb schema check` validates the file; `oliviadb profile check` reports how each grant
is served and flags undeclared scans on non-search grants. Deploy by naming the file in
the configuration and restarting:

<!-- test: start/05-schema.sh -->
```sh
oliviadb schema check bank.olv
oliviadb profile check bank.olv
oliviadb schema lock bank.olv          # bank.lock keeps the field numbers: commit it with bank.olv
cat > config.json <<EOF
{"listen": "127.0.0.1:8443", "native_listen": "127.0.0.1:7655", "dir": "data",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "schema": "bank.olv",
 "api_keys": [
   {"sha256": "$(oliviadb-server --hash-key - < api-key)", "tenant": "acme", "principal": "app", "scopes": ["read", "write"]},
   {"sha256": "$(oliviadb-server --hash-key - < api-key-globex)", "tenant": "globex", "principal": "app", "scopes": ["read", "write"]}]}
EOF
kill "$(cat oliviadb.pid)"; while kill -0 "$(cat oliviadb.pid)" 2>/dev/null; do sleep 0.1; done
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
```

With the container image: mount the file and name it, and name the principal whose profile
it is:

```sh
docker rm -f oliviadb    # the container of step 1; its data stay in the volume oliviadb-data
docker run -d --name oliviadb -p 127.0.0.1:8443:8443 -p 127.0.0.1:7655:7655 \
  -e OLIVIADB_NATIVE=1 -e OLIVIADB_PRINCIPAL=app -e OLIVIADB_TENANT=acme \
  -e OLIVIADB_SCHEMA=/etc/oliviadb/bank.olv -v "$PWD/bank.olv:/etc/oliviadb/bank.olv:ro" \
  -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.7
```

The server's log names the aggregates it serves (`native aggregates: Customer`) and any it
cannot serve, with the reason.

## First data

<!-- test: start/06-data.sh -->
```sh
. ./oliviadb.env
H="Authorization: Token $OLIVIADB_KEY"
curl -fsS -X POST "$OLIVIADB_URL/v1/aggregates/Customer/C1" -H "$H" -H 'content-type: application/json' \
  -d '{"fields": {"name": "Ada Lovelace", "branch": "B1"}}'
curl -fsS -X POST "$OLIVIADB_URL/v1/aggregates/Customer/C1/Account/A1" -H "$H" -H 'content-type: application/json' \
  -d '{"fields": {"currency": "EUR", "balance": "100.00", "status": "open"}}'
curl -fsS "$OLIVIADB_URL/v1/aggregates/Customer/C1?tree=true" -H "$H"
# The other tenant has its own namespace: no C1 there.
test "$(curl -s -o /dev/null -w '%{http_code}' -H "Authorization: Token $(cat api-key-globex)" \
  "$OLIVIADB_URL/v1/aggregates/Customer/C1")" = 404
```

## Change it later

Code that finds records by a unique index keeps working when a level is added to the tree: see
[Code that survives a change of the tree](indexes.md#code-that-survives-a-change-of-the-tree).

A schema changes by a new version of the file. Data already stored stays as it was
written: every stored version records the layout it was written with, and reads show the
fields a newer layout adds with their defaults. Before restarting with the new file, plan
it against the deployed one; the plan refuses changes that would break stored data or
callers, and a server started with such a schema refuses to start, naming them ([schema evolution](spec/schema.md#45-schema-evolution-checks)): changing a key, reusing
a field number with another type, removing or renaming a field a deployed profile grants (two versions: the grant first), moving a type. The
deployed schema is the one the server first served, recorded when it starts, not when the first
record is written: a later schema is checked against it even if nothing was stored under it.

Version 2 adds the customer's e-mail address (which the `app` profile may update), a `Card`
type before `Account`, lets `app` watch the accounts' changes, and lets one transaction of
`app` write up to four customers (`txn scope cross max 4 records`: a transfer between two
customers is one transaction, [concepts](concepts.md#transactions); this is newer than release
0.1.3, whose binaries and `:0.1` image refuse the line: leave it out there). A new type
may go anywhere:
the server records the codes the deployed types' keys were written with (every node type has
one, part of every stored key) and keeps them, giving a new type a free code between its
neighbours:

<!-- test: start/bank-v2.olv -->
```text
schema bank version 2

aggregate Customer {
  key id: string(12)
  name:   string(80)
  branch: string(4)
  email:  string(120)

  child Card [pan: string(19)] unique {
    account: ref ../Account
  }

  child Account [number: string(20)] unique {
    currency: string(3)
    balance:  decimal(18,2)
    status:   enum { open = "O", closed = "C" }

    child Entry [posted: timestamp desc, seq: int32] unique {
      amount: decimal(18,2)
      memo:   text
    }
  }
}

index account_by_number on Customer/Account(number) unique

profile app for service "app" {
  consistency strong
  txn scope cross max 4 records

  get    Customer/{id}/**
  list   Customer limit 100
  list   Customer/{id}/Account
  range  Customer/{id}/Account/{n}/Entry by posted limit 100
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Entry
  insert Customer/{id}/Card
  update Customer/{id}               fields(email)
  update Customer/{id}/Account/{n}  fields(balance, status)
  lookup account_by_number -> Customer
  watch  Customer/*/Account
}
```

<!-- test: start/07-change.sh -->
```sh
cp bank.olv bank-v1.olv           # the deployed version, to plan against
cp bank-v2.olv bank.olv           # your edited file
oliviadb schema lock bank.olv     # the new fields get their numbers in bank.lock
oliviadb schema plan bank.olv --against bank-v1.olv
kill "$(cat oliviadb.pid)"; while kill -0 "$(cat oliviadb.pid)" 2>/dev/null; do sleep 0.1; done
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
. ./oliviadb.env
# What version 1 wrote reads as it was: the customer (with the new field's default, ""),
# and its account, an Account with its balance.
TREE=$(curl -fsS "$OLIVIADB_URL/v1/aggregates/Customer/C1?tree=true" -H "Authorization: Token $OLIVIADB_KEY")
echo "$TREE" | grep -q '"balance":"100.00"'
echo "$TREE" | grep -q '"path":"Customer/C1/Account/A1","type":"Account"'
```

The plan prints one line per change and `plan accepted` (exit code 0), or the refused
changes (exit code 3).

A profile that changed is itemized, one line per difference, and what a caller of the deployed
version loses is marked `warning`:

```text
warning profile app: loses lookup account_by_iban
ok      profile app: gains list Customer/Account
```

Grants of every verb (`get`, `list`, `range`, `lookup`, `search`, `watch`, `insert`, `update`,
`delete`) are compared: a grant removed, or narrowed (fewer `fields`, more `except`, a lower
`limit`, another `by` field, writes only by `propose`), loses access; a grant added or widened
gains it. A row rule, a mask or `pii masked` added, a lower quota, an approval taken away and
`txn scope cross` removed also lose access; removing them gains it. A plan that loses access is
still accepted (the schema is valid); callers that still use the lost access are refused after
the deployment. In CI, `oliviadb schema plan --fail-on-lost-access` exits 3 when access is lost,
and `--json` carries `loses_access`, `profiles` and `profile_changes`. Keep the deployed file under version control: it is what the next
plan compares against.

The gate in CI, on two small files (the deployed `shop.olv` and an edit that drops the `list` grant and the
lookup of the profile):

<!-- test: guide-plan/shop-v1.olv -->
```text
schema shop version 1

aggregate Item {
  key sku: string(20)
  name: string(40)
}

index item_by_name on Item(name)

profile app for service "app" {
  get    Item/{sku}
  list   Item limit 50
  lookup item_by_name -> Item
}
```

<!-- test: guide-plan/shop-v2.olv -->
```text
schema shop version 2

aggregate Item {
  key sku: string(20)
  name: string(40)
}

index item_by_name on Item(name)

profile app for service "app" {
  get    Item/{sku}
}
```

<!-- test: guide-plan/10-gate.sh -->
```sh
# Without the flag a plan that loses access is accepted (exit 0)...
oliviadb schema plan shop-v2.olv --against shop-v1.olv > plan.txt
grep -q 'loses list Item' plan.txt
# ...with it, it fails the build (exit 3).
rc=0; oliviadb schema plan shop-v2.olv --against shop-v1.olv --fail-on-lost-access > /dev/null || rc=$?
test "$rc" = 3
# Giving the access back is a new version (a lower one is refused): it gains access and passes.
sed 's/^schema shop version 1$/schema shop version 3/' shop-v1.olv > shop-v3.olv
oliviadb schema plan shop-v3.olv --against shop-v2.olv --fail-on-lost-access > /dev/null
```

## With your coding agent

With the OliviaDB skills installed ([step 0](get-started.md#step-0-give-your-coding-agent-the-oliviadb-skills)), the agent does this step from one request, and runs the commands above:

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write an OliviaDB schema for customers with accounts
    and account entries, an index on the account number, and a profile for our service app
    that may read customers whole, open accounts and post entries; check it and deploy it to
    the running server.
    ```

Next: [connect an application](applications.md).
