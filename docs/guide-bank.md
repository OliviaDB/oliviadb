<!-- SPDX-License-Identifier: Apache-2.0 -->
# Tutorial: build a banking application

You will build the core of a bank on OliviaDB, step by step: the data model, a server, a typed
client, a transfer between two customers that is all or nothing, access for a teller, a support
agent and an AI assistant, search by meaning, agent memory, an MCP tool interface, tests,
deployment, and backup with recovery to a point in time. Each step explains what it does and why, gives the code and commands, ends with a check you
run, and closes with a prompt that has your coding agent do the step for you. All of it runs in CI as it stands (`tools/docs-snippets.py`, group
`guide-bank`).

**What OliviaDB is, for this tutorial.** A database of **aggregates**: one customer is one
record with its accounts, entries and cards stored under it in key order, read in one call,
changed in one transaction. Who may do what is a **profile** in the schema file, enforced by the
server for every way in (HTTP, the native protocol the clients use, MCP, SQL). You need
`oliviadb` and `oliviadb-server` on your `PATH` ([run the server](run.md)), `openssl`, `curl`
and Python 3.10 or later.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/bank-model.svg"

<figcaption>Two kinds of transfer. Between customers: both accounts and both new entries in one ACID transaction. To another bank: the debit and a Transfer record in one transaction, then sending it and marking it sent, each step safe to run again</figcaption>
</figure>

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/bank-profiles.svg"

<figcaption>The same customer data seen by three callers. Each key has a principal, the principal selects a profile, and the profile decides rows, fields and masks</figcaption>
</figure>

| Step | You build | The check |
|---|---|---|
| [1](#1-model-the-aggregates) | the aggregates | you can say where the balance lives |
| [2](#2-write-the-schema-and-the-profiles) | the schema with four profiles | `schema check`, `profile check` |
| [3](#3-run-a-server) | a server with one key per caller | `/readyz` |
| [4](#4-connect-with-the-typed-client) | the typed client | a customer with an account, read back |
| [5](#5-one-acid-transfer-between-customers) | a transfer between customers | both sides or neither |
| [6](#6-profiles-for-a-teller-a-support-agent-and-an-ai-agent) | profiles in action | each caller sees its part |
| [7](#7-search-by-meaning) | search | the right entry is found |
| [8](#8-agent-memory) | memory for the assistant | recall |
| [9](#9-mcp) | tools for agents | `tools/list` and a read |
| [10](#10-tests) | the test suite | green, with concurrent transfers |
| [11](#11-deploy) | a production setup | integrity check |
| [12](#12-backup-and-recover-to-a-point-in-time) | backup, restore and recovery | the bad write is gone |

!!! note "These examples use API 1"
    In Python, TypeScript and Rust, API 1 (`codegen` without `--api 2`) is deprecated since 0.7.1;
    `codegen` says so when it writes it. For new code use [your classes as the model](sdk2/index.md)
    or [`--api 2`](typed-clients.md#generated-types-in-api-2-read-draft-patch-key).

## 1. Model the aggregates

What this step does: it decides which records belong together. Why first: an aggregate is
read in one call and is the unit the profiles grant, so everything after it follows from this
choice. Ask what is read and changed together. For a retail bank that is the customer: a
teller's screen, a statement and an onboarding check all read one customer with its accounts
and cards, and a payment changes one account of one customer.

* **`Customer`** is the aggregate. Its accounts, each account's entries (newest first) and its
  cards are **children**: one customer is one key range, read in one call.
* **The balance is a field of the account**, changed in the same transaction as the entry that
  moves it. A statement is a range of entries: no sum over history at read time.
* **Every entry has a `ref`**, the id of the payment or transfer that made it, unique through
  an index. A retried payment finds its ref and stops: every posting is idempotent.
* **A transfer between two customers is one transaction**: the debit, the credit and an entry
  on each account commit together or not at all, whichever customers they are. The profile
  allows it with `txn scope cross`.
* **A transfer to another bank is a record of its own** (`Transfer`), written in the same
  transaction as the debit, then sent, then marked sent: a saga, each step safe to repeat,
  because the other bank is not in the database and no transaction can include it.
* **Personal data** is marked `pii` and sealed per customer (`subject id`): erasing a customer
  destroys its key, and its data in the store and in backups made after the erasure becomes unreadable
  (backups of the keys taken earlier still hold the key: expire them on your retention schedule)
  ([data subjects](network-api.md#native-aggregates)).

**Check:** you can answer "where does the balance live, and what makes a retry safe?" (in the
account, and the unique ref of the entry).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, model a retail bank as OliviaDB aggregates. Say which
    records are read and changed together, where the balance lives, how a payment stays
    idempotent, which personal data is sealed per customer, and which transfers need one
    transaction and which need a saga. Explain each choice in a sentence. Write nothing yet.
    ```

## 2. Write the schema and the profiles

What this step does: it writes the model as a schema (`.olv`) with the profiles. Why: the
server serves exactly what the schema declares and each caller exactly what its profile grants,
so the access rules live next to the data and not in application code.

<!-- test: guide-bank/bank.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  subject id                                 // personal data sealed per customer, erasable
  history 7y
  name:   string(80)   pii(name)
  tax_id: string(12)   pii(tax_id)
  branch: string(4)

  child Account [number: string(20)] unique {
    currency: string(3)
    balance:  decimal(18,2)
    status:   enum { open = "O", closed = "C" }

    child Entry [posted: timestamp desc, seq: int32] unique {
      amount: decimal(18,2)
      ref:    string(32)                   // payment or transfer id: one entry per ref
      memo:   text
    }
  }

  child Card [pan: string(19)] unique {
    account: ref ../Account
    status:  enum { active = "A", blocked = "B" }
  }
}

aggregate Transfer {                         // a transfer to another bank
  key id: string(32)
  from_customer: string(12)
  from_account:  string(20)
  to_bank:       string(11)
  to_account:    string(34)
  amount:        decimal(18,2)
  state:         enum { debited = "D", sent = "S" }
}

index card_by_pan  on Customer/Card(pan) unique
index entry_by_ref on Customer/Account/Entry(ref) unique
index entry_memos vector on Customer/Account/Entry(memo) using lexical

profile core for service "bank-core" {
  consistency strong
  txn scope cross max 4 records on (Customer, Transfer)
  get    Customer/{id}/**
  list   Customer/{id}/Account
  range  Customer/{id}/Account/{n}/Entry by posted limit 100
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Entry
  insert Customer/{id}/Card
  update Customer/{id}/Account/{n}  fields(balance, status)
  update Customer/{id}/Card/{pan}   fields(status)
  lookup card_by_pan -> Customer
  lookup entry_by_ref -> Customer
  get    Transfer/{id}
  insert Transfer
  update Transfer/{id}              fields(state)
}

profile teller for service "teller" {
  consistency strong
  rows Customer where branch = $user.branch
  mask Customer.tax_id partial(4)
  get    Customer/{id}/**
  list   Customer limit 50
  insert Customer/{id}/Account/{n}/Entry
  update Customer/{id}/Account/{n}  fields(balance)
  lookup card_by_pan -> Customer
}

profile support for service "support" {
  consistency strong
  rows Customer where branch = $user.branch
  mask Customer.tax_id partial(4)
  get  Customer/{id}/**  except Customer/Account/Entry.memo
}

profile assistant for agent "assistant" {
  consistency strong
  rows Customer where branch = $user.branch
  pii masked
  get    Customer/{id}/**
  search Customer by text budget 2000 tokens
}
```

Every element, once:

| Element | Means |
|---|---|
| `schema bank version 1` | the schema's name and version; each change raises the version |
| `aggregate Customer { ... }` | a root type with its children |
| `key id: string(12)` | the key a caller names in the path (`Customer/C1`): text of at most 12 characters |
| `subject id` | each record is one data subject's: its data is sealed under a key of its own, and erasing the subject destroys that key |
| `history 7y` | old versions are kept for seven years, for reads as of a past version and the change stream |
| `name: string(80) pii(name)` | a field: name, type, and a personal-data class |
| `child Account [number: string(20)] unique { ... }` | a type under its parent; the brackets are its key parts; `unique` says they identify one record |
| `[posted: timestamp desc, seq: int32]` | a two-part key whose first part sorts newest first, the second breaks ties |
| `enum { open = "O", closed = "C" }` | names and stored codes |
| `ref ../Account` | a field holding the key of an `Account` of the same customer; refused unless it exists |
| `index ... unique` | a lookup, and a refusal of a second record with the same value |
| `index entry_memos vector on ...(memo) using lexical` | an index of **meaning**: one vector per memo, built in the background. `using lexical` needs no model files and matches words and word fragments; [configure a model](models.md) and leave `using` out for paraphrases ([vector search](vector-search.md)) |
| `profile NAME for service\|agent "ID"` | what the caller whose key has principal `ID` may do. Everything not granted is refused (403) |
| `txn scope cross max 4 records on (Customer, Transfer)` | one transaction may write up to four records of these aggregates, all or none; without it a profile writes one aggregate record per transaction |
| `rows Customer where branch = $user.branch` | only customers whose `branch` equals the `branch` attribute of the caller's key are visible; others are not found (404) |
| `mask Customer.tax_id partial(4)` | the caller sees the last four characters; each earlier one is `*` |
| `pii masked` | every `pii` field is masked for this caller |
| `get PATH`, `list`, `range ... by FIELD limit N`, `insert`, `update ... fields(...)`, `lookup INDEX -> Type`, `search Type by text budget N tokens` | grants; `{id}` is a key the caller names, `/**` means everything under a record |
| `except Customer/Account/Entry.memo` | takes a field out of every read |

The whole language: [schema language](schema-language.md#profiles). Check it:

<!-- test: guide-bank/00-check.sh -->
```sh
oliviadb schema check bank.olv
oliviadb profile check bank.olv
```

**Check:** both commands exit 0, and `profile check` lists how each grant is served (a key
range, an index, a limited listing).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write bank.olv: Customer (subject id, history 7y, pii on
    name and tax id) with accounts, entries newest first and cards; unique indexes on card number
    and entry ref; a vector index on entry memos; a Transfer aggregate; and four profiles: core
    (the bank's service, may write two customers in one transaction), teller (own branch, tax id
    masked, may post entries), support (own branch, tax id masked, no memos, read only) and
    assistant (an AI agent: own branch, personal data masked, search by meaning, read only).
    Explain every line you write. Check it with `oliviadb schema check` and
    `oliviadb profile check`.
    ```

## 3. Run a server

What this step does: it starts a server with the schema and one API key per principal. Why: the
principal of a key selects the profile, and the key's attributes feed the row rules. The
server keeps only the SHA-256 of a key (`oliviadb-server --hash-key`).

<!-- test: guide-bank/01-run.sh -->
```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
(umask 077; for k in core teller support assistant admin; do openssl rand -hex 24 > api-key-$k; done)
cp api-key-core api-key
h() { oliviadb-server --hash-key - < "api-key-$1"; }
cat > config.json <<EOF2
{"listen": "127.0.0.1:8443", "native_listen": "127.0.0.1:7655", "dir": "data",
 "tls": {"cert": "server.pem", "key": "server.key"}, "schema": "bank.olv",
 "api_keys": [
  {"sha256": "$(h core)",      "tenant": "bank", "principal": "bank-core", "scopes": ["read", "write"]},
  {"sha256": "$(h teller)",    "tenant": "bank", "principal": "teller",    "scopes": ["read", "write"], "attrs": {"branch": "B1"}},
  {"sha256": "$(h support)",   "tenant": "bank", "principal": "support",   "scopes": ["read"],           "attrs": {"branch": "B1"}},
  {"sha256": "$(h assistant)", "tenant": "bank", "principal": "assistant", "scopes": ["read", "write"], "attrs": {"branch": "B1"}},
  {"sha256": "$(h admin)",     "tenant": "bank", "principal": "ops",       "scopes": ["read", "admin"]}]}
EOF2
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
```

| Key of `config.json` | Means |
|---|---|
| `listen`, `native_listen` | the HTTPS API (also MCP and the console) and the native protocol the typed clients use |
| `dir` | the server's data directory: all the data is here |
| `tls` | certificate and key files; use your own in production |
| `schema` | the schema the server serves |
| `api_keys[]` | `sha256` of the key; `tenant` (a separate keyspace); `principal` (selects the profile of the schema); `scopes` (the key's scopes: `read`, `write` for writes and agent memory, `admin` for operators); `attrs` (values rules read as `$user.NAME`) |

**Check:** `/readyz` printed `{"status":"ok"}`; the script stops otherwise.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, start a local OliviaDB server for bank.olv with TLS and
    five API keys: bank-core, teller, support and assistant, each with attribute branch=B1, plus
    an admin key. Keep only the keys' SHA-256 in the configuration. Show that /readyz answers
    before anything else runs and print each key's principal and profile.
    ```

## 4. Connect with the typed client

What this step does: it generates code from the schema for one profile and connects. Why typed:
the generated code has a model per record type, typed keys and the profile's grants in its
types, so an operation the profile does not grant does not compile (Rust, Java, TypeScript) or
does not type-check (Python, with mypy).

=== "Python"

    ```sh
    pip install oliviadb          # Python 3.10 or later
    oliviadb codegen bank.olv --lang python --profile core --api 2 --out .
    ```

=== "Rust"

    ```sh
    cargo add oliviadb
    oliviadb codegen bank.olv --lang rust --profile core --api 2 --out bank-core
    ```

=== "Java"

    Java 17 or later; `com.olivia-db:oliviadb-client` ([versions](applications.md#install-the-client)):

    ```sh
    oliviadb codegen bank.olv --lang java --profile core --api 2 --out src
    ```

=== "TypeScript"

    ```sh
    npm install @olivia-db/client      # Node.js 22.18 or later
    oliviadb codegen bank.olv --lang ts --profile core --api 2 --out .
    ```

The other languages' programs for the same calls are in [connect an application](applications.md#the-program)
and [typed clients](typed-clients.md#the-program), each run in CI; this tutorial's code is Python.
Connect once and open two customers:

<!-- test: guide-bank/bank_ops.py -->
```python
"""The bank's operations on the typed client generated for profile core: posting entries and
transfers between customers."""

import datetime
import zlib
from decimal import Decimal

from bank_core_v2 import (
    Account, AccountKey, AccountPatch, CustomerKey, EntryDraft, EntryKey, find_entry_by_ref,
)
from oliviadb.v2 import Db, Txn

class Refused(Exception):
    """The bank refuses the operation (account closed, funds insufficient)."""

def post_all(db: Db, legs: list[tuple[str, str, Decimal, str]], memo: str, posted: datetime.datetime) -> bool:
    """Entries on one or more accounts and the balances they change, in one transaction: all or
    none, whichever customers the accounts belong to. `legs` are (customer, account, amount,
    ref). Returns False when the first leg's ref was applied before."""
    if db.find(find_entry_by_ref(legs[0][3])).hits:
        return False                          # applied before

    def work(t: Txn) -> None:
        for cid, number, amount, ref in legs:
            keys = (CustomerKey(id=cid), AccountKey(number=number))
            a = t.read(Account, *keys).model  # a write by anyone else fails the commit: run_txn runs work again
            if a.status != "open":
                raise Refused(f"account {number} is closed")
            if a.balance + amount < 0:
                raise Refused(f"account {number}: insufficient funds")
            seq = zlib.crc32(ref.encode()) & 0x7FFFFFFF
            t.insert(EntryDraft(amount=amount, ref=ref, memo=memo), *keys, EntryKey(posted=posted, seq=seq))
            t.update(AccountPatch(add_balance=amount), *keys)

    db.run_txn(work)
    return True

def post(db: Db, cid: str, number: str, amount: Decimal, ref: str, memo: str, posted: datetime.datetime) -> bool:
    """One entry and the balance it changes, once per ref, never below zero."""
    return post_all(db, [(cid, number, amount, ref)], memo, posted)

def transfer(db: Db, tid: str, frm: tuple[str, str], to: tuple[str, str], amount: Decimal,
             posted: datetime.datetime) -> bool:
    """Money from one customer's account to another customer's: the debit, the credit and both
    entries in one transaction (the profile's `txn scope cross`)."""
    return post_all(db, [(frm[0], frm[1], -amount, f"{tid}-D"), (to[0], to[1], amount, f"{tid}-C")],
                    f"transfer {tid}", posted)
```

<!-- test: guide-bank/open.py -->
```python
"""Open two customers of branch B1 with a EUR account of 20.00 each, and one of branch B2."""

import os
from decimal import Decimal

from bank_core_v2 import AccountDraft, AccountKey, CustomerDraft, CustomerKey, CustomerSubtree
from oliviadb.native import NativeClient
from oliviadb.v2 import Db

# One client per process, shared by every thread; closed when the program ends (the `with`).
with NativeClient.connect_tls("localhost", 7655, "token", open("api-key-core").read().strip(),
                              ca_file=os.environ["OLIVIADB_CA_FILE"]) as native:
    db = Db(native)                      # the typed handle: thread-safe, one per process
    for cid, name, branch in [("T1", "Ada Lovelace", "B1"), ("T2", "Alan Turing", "B1"), ("T3", "Grace Hopper", "B2")]:
        customer = CustomerKey(id=cid)
        db.insert(CustomerDraft(name=name, tax_id=f"1234567{cid[1]}9012", branch=branch), customer)
        db.insert(AccountDraft(currency="EUR", balance=Decimal("20.00"), status="open"),
                  customer, AccountKey(number=f"{cid}-EUR"))
    ada = db.get_tree(CustomerSubtree, CustomerKey(id="T1")).value
    assert ada.node.name == "Ada Lovelace" and ada.accounts[0].node.balance == Decimal("20.00")
print("opened")
```

<!-- test: guide-bank/02-open.sh -->
```sh
oliviadb schema lock bank.olv   # the field numbers: commit bank.lock with the schema
oliviadb codegen bank.olv --lang python --profile core --api 2 --out .
OLIVIADB_CA_FILE=$PWD/server.pem python3 open.py
```

The calls: `NativeClient.connect_tls(host, port, "token", key, ca_file=...)` opens one TLS
connection that carries many requests at once; `Db(native)` wraps it with the generated types;
`db.insert(CustomerDraft(...), CustomerKey(...))` writes a new record: its fields, then its key;
`db.get_tree(CustomerSubtree, key)` reads a record **with everything under it** in one call.

**Thread-safety and lifecycle.** The `Db` and the client under it are **thread-safe and made
once per process**: create them at start-up, share them with every thread or request handler,
close the native client at shutdown (`with`, `close()`, `native.close()`). Do not make a client
per request and do not pool them. A transaction exists only inside your function (`run_txn`,
`txn`): it is not an object to keep or share. A change stream belongs to one thread. In Rust the
`Db` is `Send + Sync` (`Arc<Db>`); in Java a singleton bean; in TypeScript one per process with
any number of requests in flight. The table per language:
[typed clients](typed-clients.md#concurrency-and-lifecycle), [SDKs](sdks.md#concurrency-and-lifecycle).

**Check:** the script prints `opened` (the assertions read the customer back with its account).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, generate the typed client for profile core of bank.olv in
    our language with `oliviadb codegen`, add it to the build, create one client per process
    (closed at shutdown), and write a small program that opens two customers each with one EUR
    account of 20.00 and reads one back. Run it against the local server.
    ```

<a id="transfers-between-customers"></a>

## 5. One ACID transfer between customers

What this step does: it moves money between two customers in **one transaction**. Why this way:
the transaction keeps the books right under retries and concurrent writers, which the code's
timing cannot:

* **One transaction per posting**: the entry, the balance change (`add`: relative, no lost
  update) and the precondition that the account is `unchanged` since the version the balance
  check read. If another payment committed in between the server answers 412 and `run_txn`
  reads again: no overdraft slips between check and write.
* **Idempotency by `ref`**: the unique index `entry_by_ref` refuses a second entry with the same
  ref, so a retry (a timeout, a crash, a 504 `outcome-unknown`) posts at most once.
* **All or none**: both entries, both balance changes and both preconditions commit together or
  not at all. A refusal on either side leaves both accounts as they were.
* **The profile declares `txn scope cross`** (`core`, in the schema above). Under the default,
  `aggregate`, the server refuses a transaction that writes a second customer (403).

<!-- test: guide-bank/typed_bank.py -->
```python
"""Card payments and transfers between customers, on the opened customers."""

import datetime
import os
from decimal import Decimal

from bank_core_v2 import Account, AccountKey, CustomerKey
from bank_ops import Refused, post, transfer
from oliviadb.native import NativeClient
from oliviadb.v2 import Db

with NativeClient.connect_tls("localhost", 7655, "token", open("api-key-core").read().strip(),
                              ca_file=os.environ["OLIVIADB_CA_FILE"]) as native:
    db = Db(native)
    at = datetime.datetime(2026, 12, 1, 9, tzinfo=datetime.timezone.utc)
    assert post(db, "T1", "T1-EUR", Decimal("-12.50"), "pay-T1-1", "coffee beans", at)
    assert not post(db, "T1", "T1-EUR", Decimal("-12.50"), "pay-T1-1", "coffee beans", at)  # the same ref
    try:
        post(db, "T1", "T1-EUR", Decimal("-50.00"), "pay-T1-2", "rent", at)
        raise AssertionError("overdrawn")
    except Refused:
        pass
    later = at + datetime.timedelta(hours=1)
    assert transfer(db, "TR-1", ("T2", "T2-EUR"), ("T1", "T1-EUR"), Decimal("5.00"), later)
    assert not transfer(db, "TR-1", ("T2", "T2-EUR"), ("T1", "T1-EUR"), Decimal("5.00"), later)  # run again
    try:                                      # 20.00 is not there: neither side changes
        transfer(db, "TR-2", ("T2", "T2-EUR"), ("T1", "T1-EUR"), Decimal("20.00"), later)
        raise AssertionError("overdrawn")
    except Refused:
        pass
    assert db.get(Account, CustomerKey(id="T1"), AccountKey(number="T1-EUR")).balance == Decimal("12.50")   # 20 - 12.50 + 5
    assert db.get(Account, CustomerKey(id="T2"), AccountKey(number="T2-EUR")).balance == Decimal("15.00")   # 20 - 5
print("transfer: ok")
```

<!-- test: guide-bank/03-transfer.sh -->
```sh
OLIVIADB_CA_FILE=$PWD/server.pem python3 typed_bank.py
```

A transaction is all or none and serialisable over any records its profile may write
([concepts](concepts.md#transactions)). The profile bounds it: `txn scope cross` lets one
transaction write several aggregate records, `max 4 records` caps how many, and
`on (Customer, Transfer)` names the aggregates. Without `txn scope cross` a second record is
refused with 403; over the bound the server answers 413. **Contention is the cost to plan for:**
two transfers that touch the same account conflict, and one is answered 412 and runs again. A
ledger account that every transfer touches is a hot spot; keep such totals out of the transfer
(a statement sums entries) or split them. A transfer **to another bank** is the one place for a
saga: the debit and a `Transfer` record in one transaction, then sending, then marking `sent`;
see [the model](#1-model-the-aggregates) and the `Transfer` aggregate in the schema.

**Check:** the script prints `transfer: ok`: the retried payment and the retried transfer posted
once, the overdraft and the 20.00 transfer changed nothing.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write transfer(from, to, amount, id) on the typed client of
    profile core: one transaction that checks both accounts are open and the debit does not take
    the balance below zero, inserts one entry on each account with a unique ref, and changes both
    balances with `add`, with an `unchanged since` precondition on each account read. Run it
    twice with the same id, then with an amount that overdraws, and show that the second run
    posts nothing and the overdraft changes neither account.
    ```

## 6. Profiles for a teller, a support agent and an AI agent

What this step does: it shows that the same record reads differently for each caller, as the
profiles say. Why a script: access rules are only as good as a test that tries to break them.

<!-- test: guide-bank/people.py -->
```python
"""What the teller, the support agent and the AI assistant each see and may do."""

import os

from oliviadb import OliviaDbError
from oliviadb.native import NativeClient

ca = os.environ["OLIVIADB_CA_FILE"]

def connect(who):
    return NativeClient.connect_tls("localhost", 7655, "token", open(f"api-key-{who}").read().strip(), ca_file=ca)

def status_of(call):
    try:
        call()
    except OliviaDbError as e:
        return e.status
    return None

def entry_fields(tree):
    return [e["fields"] for a in tree["children"]["Account"] for e in a.get("children", {}).get("Entry", [])]

# The teller: its branch, the tax id masked to its last four characters, may post an entry.
with connect("teller") as db:
    t1 = db.get("Customer/T1", {"tree": "true"}).to_json(False)
    assert t1["fields"]["name"] == "Ada Lovelace" and t1["fields"]["tax_id"].endswith("9012")
    assert "1234567" not in t1["fields"]["tax_id"]
    assert status_of(lambda: db.get("Customer/T3", {})) == 404          # another branch is not found
    assert status_of(lambda: db.write("PATCH", "Customer/T1", {"fields": {"name": "x"}})) == 403   # no such grant
    assert any(f["memo"] == "coffee beans" for f in entry_fields(t1))   # tellers read memos

# The support agent: the same rows and mask, no memos, no writes.
with connect("support") as db:
    t1 = db.get("Customer/T1", {"tree": "true"}).to_json(False)
    assert t1["fields"]["tax_id"].endswith("9012") and "1234567" not in t1["fields"]["tax_id"]
    assert all("memo" not in f for f in entry_fields(t1)), entry_fields(t1)
    assert status_of(lambda: db.get("Customer/T3", {})) == 404
    assert status_of(lambda: db.write("POST", "Customer/T9", {"fields": {"name": "x", "tax_id": "x", "branch": "B1"}})) == 403

# The AI assistant: personal data masked as `pii masked` says, nothing written.
with connect("assistant") as db:
    t1 = db.get("Customer/T1", {}).to_json(False)
    print("assistant sees:", t1["fields"])
    assert t1["fields"]["name"] != "Ada Lovelace" and t1["fields"]["tax_id"] != "123456799012"
    assert status_of(lambda: db.get("Customer/T3", {})) == 404
    assert status_of(lambda: db.write("PATCH", "Customer/T1", {"fields": {"branch": "B2"}})) == 403
print("profiles: as the schema says")
```

<!-- test: guide-bank/04-profiles.sh -->
```sh
OLIVIADB_CA_FILE=$PWD/server.pem python3 people.py
```

Read it as a table of what each caller got: **teller** (rows of its branch, tax id masked, memos
visible, may post entries and update balances); **support** (rows and mask like the teller,
memos removed by `except`, read only); **assistant** (personal data masked by `pii masked`, read
only, and the means to search). A customer of another branch is **not found** (404) rather than
forbidden, so a caller cannot even learn that it exists. A call without a grant is 403. The same
rules apply over HTTP, MCP and SQL: nothing to remember in each service.

**Check:** the script prints `profiles: as the schema says`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write a script that calls the server with the teller, the
    support and the assistant keys and shows, for customer T1 of branch B1 and T3 of branch B2,
    what each sees: the tax id and name as returned, whether entry memos are present, whether a
    write is allowed, and whether the other branch's customer is found. Every difference must
    follow from the profiles in bank.olv; assert it.
    ```

## 7. Search by meaning

What this step does: it finds entries by what their memo says. Why: an assistant answers "what
did she buy at the roaster?" from words, not from keys. The index declared in step 2
(`index entry_memos vector ... using lexical`) keeps one vector per memo, built in the
background; a write does not wait for it, a search can wait for a version. The search runs
under the caller's profile: it needs `search` on the aggregate and `get` on the node, row rules
and masks apply, and a field the profile hides is not scored.

<!-- test: guide-bank/05-search.sh -->
```sh
H="Authorization: Token $(cat api-key-assistant)"
for i in $(seq 1 50); do
  curl -sS --cacert server.pem -H "$H" -H 'content-type: application/json' \
    https://localhost:8443/v1/vector-search/entry_memos -d '{"query": "coffee", "limit": 3}' > search.json || true
  python3 -c 'import json,sys; r=json.load(open("search.json")); sys.exit(0 if r.get("results") else 1)' && break
  sleep 0.2
done
python3 - <<'PY'
import json
r = json.load(open("search.json"))
print(r["search_method"], [(x["path"], x["fields"]["memo"]) for x in r["results"]])
assert r["results"] and r["results"][0]["fields"]["memo"] == "coffee beans"
assert not any(x["path"].startswith("Customer/T3/") for x in r["results"])   # B2's T3 never appears
PY
```

The call is `POST /v1/vector-search/<index>` with `query` (text), `limit`, an equality `filter`
on ordinary fields, and `min_version` to read your own write (a 503 means the index is catching
up: retry). The same search is the MCP tool `aggregate_vector_search`, the native route
`VECTOR_SEARCH` and the SQL function `vector_search`; the result lists nodes with `path` and
`distance` (lower is nearer). For paraphrases rather than shared words, configure a model
([models](models.md)) and leave `using lexical` out; the index is rebuilt when the model
changes. A remote model receives the indexed text: check that it may. A `pii` field cannot be an
index part unless the declaration says so ([vector search](vector-search.md#freshness-and-permissions)).
Ranked text search of whole records (`search Customer by text`, `POST /v1/search/Customer`) needs
no index and is granted the same way.

**Check:** the script prints the method (`exact` or `hnsw`) and the path of the coffee entry.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add search over entry memos to the bank: the vector index
    on Entry(memo) in bank.olv, a search endpoint in our service that calls
    POST /v1/vector-search/entry_memos with the assistant's key and passes the write's version as
    min_version, and a test that finds "coffee beans" with the query "coffee" and finds nothing
    for a customer of another branch. Say what changes when I configure an embedding model.
    ```

## 8. Agent memory

What this step does: it lets the assistant remember what customers said, across conversations.
Why: the assistant's context is short; memory is a separate store of episodes and **facts**
(entity, attribute, value, with the time they hold), searched by question. It lives in the same
server and directory, under the key's tenant and principal; `write` in the key's `scopes`
turns it on, leave it out to turn it off. Memory is not the bank's ledger: it holds what the
agent learned, and the bank's data stays in aggregates.

<!-- test: guide-bank/06-memory.sh -->
```sh
H="Authorization: Token $(cat api-key-assistant)"
post() { curl -fsS --cacert server.pem -H "$H" -H 'content-type: application/json' "https://localhost:8443$1" -d "$2"; }
post /v1/memory/remember '{"step_id": "ada-1", "thread": "support-T1",
  "text": "Ada Lovelace called: she moved to Lyon and wants her card sent there.",
  "entities": ["Ada Lovelace"],
  "facts": [{"entity": "Ada Lovelace", "attr": "city", "value": "Lyon"}]}' > remembered.json
# The same step again is not written twice.
post /v1/memory/remember '{"step_id": "ada-1", "thread": "support-T1",
  "text": "Ada Lovelace called: she moved to Lyon and wants her card sent there.",
  "entities": ["Ada Lovelace"],
  "facts": [{"entity": "Ada Lovelace", "attr": "city", "value": "Lyon"}]}' | grep -q '"replayed":true'
post /v1/memory/recall '{"query": "Where does Ada Lovelace live?", "budget": 300}' > recall.json
python3 -c 'import json; t=json.load(open("recall.json"))["text"]; print(t); assert "Ada Lovelace location: Lyon" in t'
```

| Member of `remember` | Means |
|---|---|
| `step_id` | the agent's step: the same step sent again is not written twice (required) |
| `thread` | the conversation; recall favours its recent episodes |
| `text` | the episode as said or written |
| `entities` | who it is about; erasing an entity erases its episodes |
| `facts` | `entity`, `attr`, `value`: what the agent took from the text; the value must appear in it |
| `visibility` | `private` (the writer, default), `team:<name>` or `tenant` |

More (correcting a fact, asking the past, forgetting a person with a two-person confirmation):
[agent memory](agent-memory.md).

**Check:** the second `remember` answered `"replayed":true` and `recall` printed the fact.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, give the bank's AI assistant a memory: after each support
    conversation call /v1/memory/remember with a step_id, the thread, the text, the entities
    and the facts the assistant took from it, and before each answer call /v1/memory/recall.
    Write a test that remembers "Ada moved to Lyon", recalls it by question, repeats the same
    step_id and shows that nothing is written twice.
    ```

## 9. MCP

What this step does: it gives AI agents the data and memory as **tools** over the Model Context
Protocol. Why: an agent runtime lists the tools and calls them itself; nothing to write in the
agent. `POST /mcp` on `oliviadb-server` serves it. Each tool call runs the same handler as the
HTTP route **for the caller's key**, so the profile applies exactly as in step 6. A client is
configured with the URL `https://<server>/mcp` and the header `Authorization: Token <key>`; here
is one request by hand:

<!-- test: guide-bank/07-mcp.sh -->
```sh
mcp() { curl -fsS --cacert server.pem -H "Authorization: Token $(cat api-key-assistant)" -H 'Content-Type: application/json' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H "Mcp-Method: $1" ${3:+-H "Mcp-Name: $2"} \
  https://localhost:8443/mcp -d "${3:-$2}"; }
META='"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}'
mcp tools/list "{\"jsonrpc\": \"2.0\", \"id\": 1, \"method\": \"tools/list\", \"params\": {$META}}" \
  | python3 -c 'import json,sys; names = [t["name"] for t in json.load(sys.stdin)["result"]["tools"]]; print(" ".join(names)); assert "aggregate_read" in names and "aggregate_vector_search" in names'
mcp tools/call aggregate_read "{\"jsonrpc\": \"2.0\", \"id\": 2, \"method\": \"tools/call\", \"params\": {$META,
  \"name\": \"aggregate_read\", \"arguments\": {\"path\": \"Customer/T1\"}}}" \
  | python3 -c 'import json,sys; f = json.load(sys.stdin)["result"]["structuredContent"]["fields"]; print(f); assert f["name"] != "Ada Lovelace"'
# Another branch's customer: a tool error, 404.
mcp tools/call aggregate_read "{\"jsonrpc\": \"2.0\", \"id\": 3, \"method\": \"tools/call\", \"params\": {$META,
  \"name\": \"aggregate_read\", \"arguments\": {\"path\": \"Customer/T3\"}}}" \
  | python3 -c 'import json,sys; r = json.load(sys.stdin)["result"]; assert r["isError"] is True, r'
```

The tools of the data are `aggregate_read`, `aggregate_lookup`, `aggregate_search`,
`aggregate_vector_search` and `aggregate_txn` (writes, with the profile's grants), and beside
them the memory tools `memory_remember`, `memory_recall` and others, grouped by the key's
`scopes` (`read`, `write`, `admin`). For one agent that must not see the data tools, set
`"mcp_data": false` on its key; `"mcp_data": false` in the server configuration removes them for
everyone. A browser request whose `Origin` does not name the server is refused. Everything:
[MCP server](mcp.md).

**Check:** `tools/list` printed the tool names, the read returned masked fields, and the other
branch's customer was a tool error.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, connect our MCP client (describe which one) to the bank's
    OliviaDB at https://<server>/mcp with the assistant's key in an Authorization header, list the
    tools it is offered, and have it answer "what did customer T1 buy with coffee in the memo?"
    through aggregate_vector_search and aggregate_read. Show that it cannot call aggregate_txn and
    cannot read a customer of another branch.
    ```

## 10. Tests

What this step does: it runs the rules of step 1 (no overdraft, each ref once, a transfer all or
none, concurrent writers consistent) against the server. Why a real server: schemas, profiles,
transactions and retries are the server's work, and a fake would test the fake. The expected
balances are worked out by hand from the operations, never copied from a run.

<!-- test: guide-bank/test_bank.py -->
```python
"""The bank against a live server. Expected balances are worked out by hand."""

import datetime
import os
import threading
import unittest
from decimal import Decimal

from bank_core_v2 import Account, AccountDraft, AccountKey, AccountPatch, CustomerDraft, CustomerKey
from bank_ops import Refused, post, transfer
from oliviadb import OliviaDbError
from oliviadb.native import NativeClient
from oliviadb.v2 import Db, Set

AT = datetime.datetime(2026, 12, 2, 9, tzinfo=datetime.timezone.utc)

def balance(db, cid):
    return db.get(Account, CustomerKey(id=cid), AccountKey(number=f"{cid}-EUR")).balance

def open_customer(db, cid, amount):
    """A customer of its own per test, so no test depends on another's balances."""
    customer = CustomerKey(id=cid)
    db.insert(CustomerDraft(name=cid, tax_id=cid, branch="B1"), customer)
    db.insert(AccountDraft(currency="EUR", balance=Decimal(amount), status="open"),
              customer, AccountKey(number=f"{cid}-EUR"))


class BankTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with open("api-key-core") as f:
            key = f.read().strip()
        cls.native = NativeClient.connect_tls("localhost", 7655, "token", key, ca_file=os.environ["OLIVIADB_CA_FILE"])
        cls.db = Db(cls.native)        # one per process, shared by every test and thread

    @classmethod
    def tearDownClass(cls):
        cls.native.close()

    def test_payment_posts_once_and_overdraft_is_refused(self):
        open_customer(self.db, "P1", "100.00")
        self.assertTrue(post(self.db, "P1", "P1-EUR", Decimal("-30.00"), "t-pay-1", "shop", AT))
        self.assertFalse(post(self.db, "P1", "P1-EUR", Decimal("-30.00"), "t-pay-1", "shop", AT))
        with self.assertRaises(Refused):
            post(self.db, "P1", "P1-EUR", Decimal("-500.00"), "t-pay-2", "bike", AT)
        self.assertEqual(balance(self.db, "P1"), Decimal("70.00"))       # 100 - 30, once

    def test_transfer_to_a_closed_account_changes_neither_side(self):
        open_customer(self.db, "C1", "100.00")
        open_customer(self.db, "C2", "50.00")
        self.db.update(AccountPatch(status=Set("closed")), CustomerKey(id="C2"), AccountKey(number="C2-EUR"))
        with self.assertRaises(Refused):
            transfer(self.db, "t-tr-closed", ("C1", "C1-EUR"), ("C2", "C2-EUR"), Decimal("1.00"), AT)
        self.assertEqual((balance(self.db, "C1"), balance(self.db, "C2")), (Decimal("100.00"), Decimal("50.00")))

    def test_concurrent_transfers_keep_the_total(self):
        """Four threads on one shared client move money back and forth between two accounts."""
        open_customer(self.db, "K1", "100.00")
        open_customer(self.db, "K2", "100.00")
        a, b = ("K1", "K1-EUR"), ("K2", "K2-EUR")
        errors = []

        def work(n):
            for i in range(5):
                tid = f"t-conc-{n}-{i}"
                src, dst = (a, b) if (n + i) % 2 else (b, a)
                for attempt in range(30):          # a 412 under contention: run again
                    try:
                        transfer(self.db, tid, src, dst, Decimal("1.00"), AT)
                        break
                    except Refused:
                        break                       # not enough on that side now: a refusal, not an error
                    except OliviaDbError as e:
                        if e.status != 412:
                            errors.append(e)
                            break

        threads = [threading.Thread(target=work, args=(n,)) for n in range(4)]
        [t.start() for t in threads]
        [t.join() for t in threads]
        self.assertEqual(errors, [])
        self.assertEqual(balance(self.db, "K1") + balance(self.db, "K2"), Decimal("200.00"))   # neither made nor lost
        self.assertGreaterEqual(min(balance(self.db, "K1"), balance(self.db, "K2")), 0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
```

<!-- test: guide-bank/08-test.sh -->
```sh
OLIVIADB_CA_FILE=$PWD/server.pem python3 test_bank.py
```

For your own project's CI start the server per test class instead of by script. The test
libraries make the certificate, the keys and the configuration for you and hand the test a
client: `OliviaDbContainer` in Java (a Testcontainers module), Python
(`oliviadb.testing`), JavaScript (`@olivia-db/client/testing`) and Rust (`oliviadb::testing`),
needing Docker and the server image ([testing](testing.md)). Use a **container per test class**
(it starts in about two seconds) and a fresh tenant per test for isolation. Fixtures are NDJSON
lines in the shape of `POST /v1/txn` operations, seeded through the schema and the profile like
production data. There is also an **ephemeral mode** of the
server (`"dir": ":memory:"` with `"ephemeral": true`, or `--ephemeral`: a temporary store with
no syncs, empty at every start, for tests only), an `ephemeral` option on every
`OliviaDbContainer`, and `oliviadb-embedded` for in-process Rust tests.

**Check:** the suite prints `OK` with three tests; run it twice on fresh servers to see the same
result.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write the test suite for our bank service against a real
    OliviaDB: balances worked out by hand, a retried payment that posts once, an overdraft and a
    transfer to a closed account that change neither account, a concurrency test with several
    threads transferring on one shared client where the total never changes, and one test per
    profile that its refusals are the ones the schema says. Start the server in the tests with
    OliviaDbContainer.
    ```

## 11. Deploy

What this step does: it turns the local setup into a production one. The same `config.json` and
schema are the deployment; what changes is who holds them:

* **Certificate**: your own, in `tls`; replaced files take effect at a restart.
* **Keys**: one per service and per agent, generated outside the repository, only the SHA-256
  in the configuration; rotate without a restart ([operations](operations.md#rotate-keys-and-certificates)).
* **Schema**: in version control, deployed with `oliviadb schema plan NEW --against OLD`, which
  refuses a change that would orphan stored data, then `oliviadb schema apply`.
* **Image**: `ghcr.io/oliviadb/oliviadb:0.7`; with your own configuration the server is run
  with `--entrypoint /usr/bin/tini -- oliviadb-server --config /etc/oliviadb/server.json`, the
  paths in it absolute into the volume (`"dir": "/data/state"`), the data volume at `/data`. See
  [the container image](docker.md#your-own-configuration) and [hardened](docker.md#run-it-hardened).
* **Limits and observability**: `http_limits`, `native_limits`, `txn_limits`
  ([limits](limits.md)); `/metrics` for operators ([observability](observability.md)); the audit
  log (`audit_log`).
* **HA**: a replicated pair is an Enterprise feature ([high availability](ha.md)).

```sh
docker run -d --name bank -p 127.0.0.1:8443:8443 -p 127.0.0.1:7655:7655 -v bank-data:/data \
  -v "$PWD/conf:/etc/oliviadb:ro" --entrypoint /usr/bin/tini \
  ghcr.io/oliviadb/oliviadb:0.7 -- oliviadb-server --config /etc/oliviadb/server.json
```

That command needs Docker and the image, which this repository's checks do not run; what they
do run is the check you would run on the deployed directory, here on the tutorial's:

<!-- test: guide-bank/09-integrity.sh -->
```sh
curl -fsS --cacert server.pem https://localhost:8443/readyz
curl -fsS --cacert server.pem -H "Authorization: Token $(cat api-key-admin)" https://localhost:8443/v1/admin/stats | head -c 300; echo
```

`oliviadb check --server-dir DIR` is the offline integrity check of the three trees and the
keys ([operations](operations.md#check-the-storage)); run it on a stopped server or a restored
copy, as step 12 does.

**Check:** `/readyz` answers and the operator key reads `/v1/admin/stats` (an application key
gets 403 there).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, write the production deployment for the bank: a compose file
    for the image ghcr.io/oliviadb/oliviadb:0.7 with our own configuration, the schema mounted
    read-only, a named volume for the data directory, our certificate, one key per service with
    only the SHA-256 in the configuration, the demo bank off, and a health check on /readyz. Start
    it, show /readyz, and run `oliviadb check` on the data directory.
    ```

## 12. Backup and recover to a point in time

What this step does: it makes the data recoverable and proves it. Why both: a **backup** gives
the state at one moment; **point-in-time recovery** (`pitr`) gives any version between a
baseline and the last sealed log, which is what undoes a bad batch. The restored copy is always
a **new** directory: the live one is never overwritten.

<!-- test: guide-bank/10-backup.sh -->
```sh
oliviadb backup --server-dir data --out backup > backup.txt
tail -1 backup.txt
oliviadb restore --backup backup --server-dir restored > restore.txt
tail -1 restore.txt
test -d restored/memory/state
oliviadb check --server-dir restored
```

<!-- test: guide-bank/11-recover.sh -->
```sh
# 1. A baseline before the incident needs the server stopped for a moment.
kill "$(cat oliviadb.pid)"; while kill -0 "$(cat oliviadb.pid)" 2>/dev/null; do sleep 0.1; done
oliviadb pitr begin --server-dir data --out baseline
start() { oliviadb-server --config config.json >> server.log 2>&1 & echo $! > oliviadb.pid
          until curl -fsS --cacert server.pem https://localhost:8443/readyz >/dev/null; do sleep 0.2; done; }
start
K="Authorization: Token $(cat api-key-core)"
w() { curl -fsS --cacert server.pem -H "$K" -H 'content-type: application/json' "$@"; }
bal() { w "https://localhost:8443/v1/aggregates/Customer/$1/Account/$1-EUR" | python3 -c 'import json,sys; print(json.load(sys.stdin)["fields"]["balance"])'; }
# 2. A good write (the version of its answer is the recovery point), then a bad one.
good=$(w -X POST https://localhost:8443/v1/txn -d '{"ops":[{"op":"update","path":"Customer/T2/Account/T2-EUR","add":{"balance":"1.00"}}]}' \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["version"])')
before=$(bal T2)
w -X POST https://localhost:8443/v1/txn -d '{"ops":[{"op":"update","path":"Customer/T2/Account/T2-EUR","add":{"balance":"1000.00"}}]}' > /dev/null
test "$(bal T2)" != "$before"
# 3. Seal the log (the server stops for it), and recover to the version of the good write.
kill "$(cat oliviadb.pid)"; while kill -0 "$(cat oliviadb.pid)" 2>/dev/null; do sleep 0.1; done
oliviadb pitr archive --server-dir data --backup baseline --out log
oliviadb pitr restore --backup baseline --log log --at "$good" --out recovered --keys-from data
# 4. A server on the recovered copy: the bad write is gone, the good one is there.
sed 's#"dir": "data"#"dir": "recovered"#' config.json > config.recovered.json
cp config.json config.live.json && cp config.recovered.json config.json
start
test "$(bal T2)" = "$before"
echo "recovered to $good: balance $(bal T2)"
```

The commands: `backup --server-dir DIR --out DIR` copies the three trees consistent at one
version, then the keys and the master key, and checks them; `restore --backup DIR --server-dir
NEW` writes a new directory; `pitr begin` takes the baseline, `pitr archive --backup BASE --out
LOG` seals the log since it, `pitr restore --backup BASE --log LOG --at VERSION --out NEW`
(or `--timestamp-ms MS`) recovers; `--keys-from DIR` supplies the **current** keys, so data
erased since the baseline stays erased: never restore pre-erasure keys. Stop the server for
`begin` and `archive`; keep the baseline and the sealed logs on separate storage. A rehearsal
needs a reference to compare with: `pitr verify`. Details, limits and sizing:
[operations](operations.md#recover-to-a-point-in-time).

**Check:** `check` reports the restored copy clean, and the recovery script prints the balance
from before the bad write.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, write the backup and recovery runbook for the bank: a
    nightly `oliviadb backup --server-dir`, a restore into a new directory with a read of a known
    customer, and a point-in-time recovery: take a baseline with `oliviadb pitr begin`, seal a log
    with `oliviadb pitr archive`, and restore to the version just before a bad batch with
    `oliviadb pitr restore --at`. Rehearse it on a copy of the data and compare the recovered
    balances with the ones before the bad batch.
    ```

## Where to go from here

* **Reads for screens**: `GET Customer/C1?tree=true&each=20` reads a customer with each
  account's newest 20 entries in one call ([native aggregates](network-api.md#native-aggregates)).
* **Events for other systems**: the change stream gives every change in order, resumable
  (`GET /v1/changes`, [change stream](network-api.md#change-stream-cdc)).
* **Reports in SQL**: the [SQL projection](sql.md) reads the same data under the same profiles.
* **Moving an existing system in**: [migrate from a relational database](guide-relational.md).
* **Other languages**: `oliviadb codegen bank.olv --lang rust|java|ts --profile core --api 2`
  ([typed clients](typed-clients.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add standing orders to this bank: a schema change with a
    new child type of Account and a profile grant, `oliviadb schema plan` against the old file,
    the typed code that executes due orders idempotently by ref, and tests against the local
    server.
    ```

