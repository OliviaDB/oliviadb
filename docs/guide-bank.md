<!-- SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial -->
# Guide: a banking application

This guide builds the core of a bank on OliviaDB end to end: customers, accounts, cards,
card payments, transfers between customers and to other banks; the schema with two profiles (the bank's
core service and a support agent); the application code; and the tests that check it
against a live server. The application is typed Python generated from the schema, with a
version on paths and JSON beside it; the calls are the same in every client
([connect an application](applications.md)). Everything below runs in CI as it stands
(`tools/docs-snippets.py`, group `guide-bank`).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/bank-model.svg"

<figcaption>Two kinds of transfer. Between customers: both accounts and both new entries in one ACID transaction. To another bank: the debit and a Transfer record in one transaction, then sending it and marking it sent, each step safe to run again</figcaption>
</figure>

## 1. Model the aggregates

What this step does: it decides which records belong together. Why first: an aggregate is
read in one call and is the unit the profiles grant, so everything after it (schema, keys,
transactions) follows from this choice.

Decide first what is read and changed together. For a retail bank that is the customer:
a teller's screen, a statement, an onboarding check all read one customer with its accounts
and cards, and a payment changes one account of one customer. So:

* **`Customer`** is the aggregate. Its accounts, each account's entries (newest first) and
  its cards are children: one customer is one key range, read in one call.
* **The balance is a field of the account**, changed in the same transaction as the entry
  that moves it. A statement is a range of entries; no sum over history at read time.
* **Every entry has a `ref`**, the id of the payment or transfer that made it, unique through
  an index. That makes every posting idempotent: a retried payment finds its ref and stops.
* **A transfer between two customers is one transaction**: the debit, the credit and an
  entry on each account commit together or not at all, serialisable, whichever customers
  they are. The profile says so with `txn scope cross` ([below](#transfers-between-customers)).
* **A transfer to another bank is a record of its own.** The other bank is not in the
  database, so no transaction can include it: a `Transfer` record with a state, written in
  the same transaction as the debit, then sent, then marked sent (a saga, each step
  idempotent).
* **Personal data** is marked `pii` and sealed per customer (`subject id`): erasing a
  customer destroys its key, and every copy of its data becomes unreadable
  ([data subjects](network-api.md#native-aggregates)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, model a retail bank as OliviaDB aggregates: which records
    are read and changed together, where the balance lives, how a payment stays idempotent, and
    which transfers need one transaction and which need a saga. Explain each choice.
    ```

## 2. The schema and the profiles

What this step does: it writes the model as a schema (`.olv`) with two profiles, the bank's
own service and a support agent. Why: the server serves exactly what the schema declares and
each caller exactly what its profile grants, so the access rules live next to the data, not in
the application.

<!-- test: guide-bank/bank.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  subject id                                 // personal data sealed per customer, erasable
  history 7y
  1 name:   string(80)   pii(name)
  2 tax_id: string(12)   pii(tax_id)
  3 branch: string(4)

  child Account [number: string(20)] unique {
    1 currency: string(3)
    2 balance:  decimal(18,2)
    3 status:   enum { open = "O", closed = "C" }

    child Entry [posted: timestamp desc, seq: int32] {
      1 amount: decimal(18,2)
      2 ref:    string(32)                   // payment or transfer id: one entry per ref
      3 memo:   text
    }
  }

  child Card [pan: string(19)] unique {
    1 account: ref ../Account
    2 status:  enum { active = "A", blocked = "B" }
  }
}

aggregate Transfer {                         // a transfer to another bank
  key id: string(32)
  1 from_customer: string(12)
  2 from_account:  string(20)
  3 to_bank:       string(11)
  4 to_account:    string(34)
  5 amount:        decimal(18,2)
  6 state:         enum { debited = "D", sent = "S" }
}

index card_by_pan  on Customer/Card(pan) unique
index entry_by_ref on Customer/Account/Entry(ref) unique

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

profile support for agent "support" {
  consistency strong
  rows Customer where branch = $user.branch
  mask Customer.tax_id partial(4)
  get  Customer/{id}/**  except Customer/Account/Entry.memo
}
```

* `core` is the bank's own service: it opens customers, accounts and cards, posts entries
  and updates balances, and runs transfers. It may update only `balance` and `status` of an
  account and `status` of a card. One of its transactions may write up to four records of
  `Customer` and `Transfer` (`txn scope cross max 4 records on (Customer, Transfer)`): a
  transfer writes two customers; every operation in it still needs its own grant.
* `support` is an AI support agent: it reads customers of the branch of the person it acts
  for (`rows ... where branch = $user.branch`, the attribute from its credentials), sees the
  tax id masked to its last four characters, does not see entry memos, and writes nothing.

`oliviadb profile check bank.olv` confirms that every granted path is served by a key range
or an index.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write bank.olv: Customer with accounts, entries newest
    first, cards and a unique index on entry refs; a Transfer aggregate; profile core that may
    write two customers in one transaction; profile support that reads its branch only with the
    tax id masked. Check it with oliviadb schema check and oliviadb profile check.
    ```

## 3. Run it

What this step does: it starts a server with the schema and one API key per principal. Why:
every later step talks to a real server over TLS, as production code does. The support key
carries the `branch` attribute its rows rule reads:

<!-- test: guide-bank/01-run.sh -->
```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
(umask 077; openssl rand -hex 24 > api-key-core; openssl rand -hex 24 > api-key-support)
cp api-key-core api-key
cat > config.json <<EOF2
{"listen": "127.0.0.1:8443", "native_listen": "127.0.0.1:7655", "dir": "data",
 "tls": {"cert": "server.pem", "key": "server.key"}, "schema": "bank.olv",
 "api_keys": [
   {"sha256": "$(oliviadb-server --hash-key "$(cat api-key-core)")", "tenant": "bank",
    "principal": "bank-core", "profiles": ["read", "memory"]},
   {"sha256": "$(oliviadb-server --hash-key "$(cat api-key-support)")", "tenant": "bank",
    "principal": "support", "profiles": ["read"], "attrs": {"branch": "B1"}}]}
EOF2
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fsS --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, start a local OliviaDB server for bank.olv with TLS and
    two API keys (principal bank-core; principal support with attribute branch=B1), and show
    that /readyz answers before anything else runs.
    ```

## 4. The application

What it does: the bank's operations (open a customer, post a card payment, transfer money)
as functions over the `core` profile. Why it is written this way: every rule of section 1
becomes one transaction with preconditions, so the database, not the code's timing, keeps
balances right under retries and concurrent writers.

The application is written against code generated from the schema for the `core` profile
([typed clients](typed-clients.md)): the account is read as an `Account`, an entry is an
`Entry.New`, and `run_txn` runs the work again when another writer came first (the 412 of the
`unchanged` precondition). An operation the profile does not grant does not type-check (mypy).
The generated code exists for Rust, Java, TypeScript and Python; this guide shows Python, and
[connect an application](applications.md) shows the same calls in the other languages.

<!-- test: guide-bank/typed_bank.py -->
```python
"""A bank's core operations with the code generated for profile core (docs/guide-bank.md):
card payments and transfers between customers."""

import datetime
import os
from decimal import Decimal

from bank_core import Account, AccountStatus, Customer, Db, Entry, Index
from oliviadb.dsl import Txn
from oliviadb.native import NativeClient


class Refused(Exception):
    """The bank refuses the operation (account closed, funds insufficient)."""


def post_all(db: Db, legs: list[tuple[str, str, Decimal, str]], memo: str, posted: datetime.datetime) -> bool:
    """Entries on one or more accounts and the balances they change, in one transaction: all or
    none, whichever customers the accounts belong to. `legs` are (customer, account, amount,
    ref). Returns False when the first leg's ref was applied before."""
    if db.lookup(Index.entry_by_ref(legs[0][3])) is not None:
        return False                          # applied before

    def work(t: Txn) -> None:
        for cid, number, amount, ref in legs:
            acct = Customer.key(cid).account(number)
            a, version = t.get(acct)          # the account as a model, and the version it was read at
            if a.status != AccountStatus.OPEN:
                raise Refused(f"account {number} is closed")
            if a.balance + amount < 0:
                raise Refused(f"account {number}: insufficient funds")
            t.unchanged_since(acct, version)  # 412 if anyone wrote it since: run_txn runs work again
            t.insert(acct.entries(), Entry.New(posted=posted, seq=1, amount=amount, ref=ref, memo=memo))
            t.update(acct, Account.Patch(add_balance=amount))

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


with NativeClient.connect_tls("localhost", 7655, "token", open("api-key-core").read().strip(),
                              ca_file=os.environ["OLIVIADB_CA_FILE"]) as native:
    db = Db(native)
    for cid, name in [("T1", "Ada Lovelace"), ("T2", "Alan Turing")]:
        db.insert(Customer.all(), Customer.New(id=cid, name=name, tax_id=cid, branch="B1"))
        db.insert(Customer.key(cid).accounts(),
                  Account.New(number=f"{cid}-EUR", currency="EUR", balance=Decimal("20.00"), status=AccountStatus.OPEN))
    at = datetime.datetime(2026, 12, 1, 9, tzinfo=datetime.timezone.utc)
    assert post(db, "T1", "T1-EUR", Decimal("-12.50"), "pay-T1-1", "coffee", at)
    assert not post(db, "T1", "T1-EUR", Decimal("-12.50"), "pay-T1-1", "coffee", at)  # the same ref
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
    assert db.get(Customer.key("T1").account("T1-EUR")).balance == Decimal("12.50")   # 20 - 12.50 + 5
    assert db.get(Customer.key("T2").account("T2-EUR")).balance == Decimal("15.00")   # 20 - 5
print("typed bank: ok")
```

<!-- test: guide-bank/03-typed.sh -->
```sh
oliviadb codegen bank.olv --lang python --profile core --out .
OLIVIADB_CA_FILE=$PWD/server.pem python3 typed_bank.py
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, generate the typed Python client for profile core of
    bank.olv with `oliviadb codegen`, write card payments and transfers between customers as
    transactions with unchanged preconditions and unique refs, and run them against the
    local server until a retried payment posts once and an overdraft is refused.
    ```

What makes it correct:

* **One transaction per posting**: the entry, the balance change (`add`, relative: no lost
  update) and a precondition that the account is `unchanged` since the version the balance
  check read. If another payment committed in between, the server answers 412 and the
  posting reads again: no overdraft can slip between check and write.
* **Idempotency by `ref`**: the unique index `entry_by_ref` refuses a second entry with the
  same ref, so a retried payment (a timeout, a crash, a 504 `outcome-unknown`) posts at most
  once; `applied` checks it first.
* **A transfer between customers is one transaction**: both entries, both balance changes
  and both `unchanged` preconditions commit together or not at all. A refusal on either side
  (a closed account, a balance that would go below zero, another writer first) leaves both
  accounts as they were.
* **A transfer to another bank** is the one place for a saga: the debit and the `Transfer`
  record are one transaction, so a transfer is never debited without its record or recorded
  without its debit; sending it and marking it sent follow, and running `transfer_out` again
  after any failure finishes it.

### Transfers between customers

A transaction is all or none and serialisable over any records of the database its profile
may write ([concepts](concepts.md#transactions)). The profile bounds it: `txn scope cross`
lets one transaction write several aggregate records, `max 4 records` caps how many, and
`on (Customer, Transfer)` names the aggregates that may be written together. Without
`txn scope cross` a profile writes one aggregate record per transaction (403 for a second);
over the bound the server answers 413 ([schema language](spec/schema.md#62-transactions)).

Contention is the cost to plan for: two transfers that touch the same account conflict, and
one of them is answered 412 and runs again. A ledger account that every transfer touches is
a hot spot; keep such totals out of the transfer (a statement sums entries) or split them.

### Without generated code: paths and JSON

The same operations on paths and JSON, with every request visible: useful for a language
without generated code, for a script, or to see what the typed code sends. This version also
has the card lookup and the transfer to another bank (the `Transfer` record and its saga);
section 5 tests it.

<!-- test: guide-bank/bank_app.py -->
```python
"""A bank's core operations on OliviaDB (docs/guide-bank.md): customers, accounts, cards,
card payments and transfers between customers."""

from decimal import Decimal

from oliviadb import OliviaDbError
from oliviadb.native import NativeClient


class Refused(Exception):
    """The bank refuses the operation (card blocked, funds insufficient, ...)."""


class Bank:
    def __init__(self, db: NativeClient):
        self.db = db

    def _write(self, method, path, body):
        """A write; an error status raises OliviaDbError (its status and problem document)."""
        return self.db.write(method, path, body)[1]

    def read(self, path, tree=False):
        """A node (or a tree) as JSON, with the version it was read at."""
        return self.db.get(path, {"tree": "true"} if tree else {}).to_json(False)

    # ---- opening ----

    def open_customer(self, cid, name, tax_id, branch):
        self._write("POST", f"Customer/{cid}", {"fields": {"name": name, "tax_id": tax_id, "branch": branch}})

    def open_account(self, cid, number, currency):
        self._write("POST", f"Customer/{cid}/Account/{number}",
                    {"fields": {"currency": currency, "balance": "0", "status": "open"}})

    def issue_card(self, cid, pan, account):
        self._write("POST", f"Customer/{cid}/Card/{pan}", {"fields": {"account": account, "status": "active"}})

    # ---- posting ----

    def applied(self, ref):
        """Whether an entry with this payment or transfer id exists (index entry_by_ref)."""
        return len(self.db.lookup("entry_by_ref", {"key": ref}).nodes()) > 0

    def post_all(self, legs, memo, posted, extra=()):
        """Entries on one or more accounts and the balances they change, in one transaction:
        all or none, whichever customers the accounts belong to. `legs` are
        (customer, account, amount, ref); `extra` are more operations of the same
        transaction. A debit is refused when its balance would go below zero, and every
        balance read is checked unchanged at commit (412 otherwise: read again and retry).
        Returns False when the first leg's ref was applied before."""
        for _ in range(5):
            if self.applied(legs[0][3]):
                return False
            ops = []
            for cid, number, amount, ref in legs:
                acct = f"Customer/{cid}/Account/{number}"
                node = self.read(acct)
                if node["fields"]["status"] != "open":
                    raise Refused(f"account {number} is closed")
                if Decimal(node["fields"]["balance"]) + amount < 0:
                    raise Refused(f"account {number}: insufficient funds")
                ops += [
                    {"op": "unchanged", "path": acct, "since": node["version"]},
                    {"op": "insert", "path": f"{acct}/Entry/{posted},1",
                     "fields": {"amount": str(amount), "ref": ref, "memo": memo}},
                    {"op": "update", "path": acct, "add": {"balance": str(amount)}},
                ]
            try:
                self.db.txn({"ops": ops + list(extra)})
                return True
            except OliviaDbError as e:
                if e.status == 409 and self.applied(legs[0][3]):
                    return False      # a concurrent retry of the same operation won
                if e.status != 412:   # 412: an account changed since it was read
                    raise
        raise RuntimeError(f"post {legs[0][3]}: the accounts kept changing")

    def post(self, cid, number, amount: Decimal, ref, memo, posted):
        """One entry and the balance it changes, in one transaction."""
        return self.post_all([(cid, number, amount, ref)], memo, posted)

    def card_payment(self, pan, amount: Decimal, ref, merchant, posted):
        """A card payment: the card found by its number, its account debited."""
        hits = self.db.lookup("card_by_pan", {"key": pan}).nodes()
        if not hits:
            raise Refused("unknown card")
        card_path = hits[0].hit                 # Customer/<id>/Card/<pan>
        cid = card_path.split("/")[1]
        card = self.read(card_path)["fields"]
        if card["status"] != "active":
            raise Refused("card blocked")
        return self.post(cid, card["account"], -amount, ref, merchant, posted)

    # ---- transfers ----

    def transfer(self, tid, frm, to, amount: Decimal, posted):
        """Money from one customer's account to another customer's: the debit, the credit and
        both entries in one transaction. Run again after any failure, it posts nothing twice
        (the refs are unique)."""
        return self.post_all([(frm[0], frm[1], -amount, f"{tid}-D"), (to[0], to[1], amount, f"{tid}-C")],
                             f"transfer {tid}", posted)

    def transfer_out(self, tid, frm, to_bank, to_account, amount: Decimal, posted, send):
        """Money to an account at another bank, which `send` delivers (the other system,
        idempotent by the transfer id). The debit and the Transfer record are one transaction;
        sending and marking it sent follow. Run again after any failure, it finishes without
        debiting twice."""
        self.post_all([(frm[0], frm[1], -amount, f"{tid}-D")], f"transfer {tid}", posted, extra=[
            {"op": "insert", "path": f"Transfer/{tid}", "fields": {
                "from_customer": frm[0], "from_account": frm[1], "to_bank": to_bank,
                "to_account": to_account, "amount": str(amount), "state": "debited"}}])
        t = self.read(f"Transfer/{tid}")["fields"]
        if t["state"] == "debited":
            send(tid, to_bank, to_account, amount)
            self._write("PATCH", f"Transfer/{tid}", {"fields": {"state": "sent"}})
```

## 5. The tests

What this step does: it runs the operations against the server and checks the outcome. Why:
the rules of section 1 (no overdraft, each ref once, a transfer all or none, the agent kept to
its branch and masks) are only as good as a test that tries to break them. The expected
balances are worked out by hand from the operations; the support agent's checks follow from
its profile.

<!-- test: guide-bank/test_bank.py -->
```python
"""The bank's operations against a live server (docs/guide-bank.md). Expected balances are
worked out by hand from the operations below."""

import os
from decimal import Decimal

from oliviadb import OliviaDbError
from oliviadb.native import NativeClient

from bank_app import Bank, Refused

env = os.environ


def connect(key):
    return NativeClient.connect_tls("localhost", 7655, "token", key, ca_file=env["OLIVIADB_CA_FILE"])


def balance(bank, cid, number):
    return Decimal(bank.read(f"Customer/{cid}/Account/{number}")["fields"]["balance"])


with connect(open("api-key-core").read().strip()) as db:
    bank = Bank(db)
    bank.open_customer("C1", "Ada Lovelace", "123456789012", "B1")
    bank.open_customer("C2", "Alan Turing", "987654321098", "B2")
    bank.open_account("C1", "C1-EUR", "EUR")
    bank.open_account("C2", "C2-EUR", "EUR")
    bank.issue_card("C1", "4111111111111111", "C1-EUR")

    assert bank.post("C1", "C1-EUR", Decimal("100.00"), "dep-1", "deposit", "2026-12-01T09:00:00Z")
    # A card payment, then the same payment again (a retry): debited once.
    assert bank.card_payment("4111111111111111", Decimal("12.50"), "auth-1", "Coffee Roasters", "2026-12-01T10:00:00Z")
    assert not bank.card_payment("4111111111111111", Decimal("12.50"), "auth-1", "Coffee Roasters", "2026-12-01T10:00:00Z")
    assert balance(bank, "C1", "C1-EUR") == Decimal("87.50")
    # More than the balance: refused, nothing written.
    try:
        bank.card_payment("4111111111111111", Decimal("500.00"), "auth-2", "Bike Shop", "2026-12-01T11:00:00Z")
        raise AssertionError("an overdraft went through")
    except Refused:
        pass
    assert balance(bank, "C1", "C1-EUR") == Decimal("87.50")
    # A transfer between two customers, run twice (as after a crash): one transaction,
    # applied once on each side.
    assert bank.transfer("T1", ("C1", "C1-EUR"), ("C2", "C2-EUR"), Decimal("37.50"), "2026-12-01T12:00:00Z")
    assert not bank.transfer("T1", ("C1", "C1-EUR"), ("C2", "C2-EUR"), Decimal("37.50"), "2026-12-01T12:00:00Z")
    assert balance(bank, "C1", "C1-EUR") == Decimal("50.00")
    assert balance(bank, "C2", "C2-EUR") == Decimal("37.50")
    # All or none: the payee's account is closed, so the payer is not debited either.
    bank._write("PATCH", "Customer/C2/Account/C2-EUR", {"fields": {"status": "closed"}})
    try:
        bank.transfer("T2", ("C1", "C1-EUR"), ("C2", "C2-EUR"), Decimal("5.00"), "2026-12-01T13:00:00Z")
        raise AssertionError("a transfer to a closed account went through")
    except Refused:
        pass
    assert balance(bank, "C1", "C1-EUR") == Decimal("50.00") and not bank.applied("T2-D")
    # More than the balance: refused, neither side written.
    bank._write("PATCH", "Customer/C2/Account/C2-EUR", {"fields": {"status": "open"}})
    try:
        bank.transfer("T3", ("C2", "C2-EUR"), ("C1", "C1-EUR"), Decimal("40.00"), "2026-12-01T14:00:00Z")
        raise AssertionError("an overdraft went through")
    except Refused:
        pass
    assert (balance(bank, "C1", "C1-EUR"), balance(bank, "C2", "C2-EUR")) == (Decimal("50.00"), Decimal("37.50"))
    # A transfer to another bank, run twice: debited once, sent (the other system dedups by id).
    sent = []
    send = lambda tid, bank_id, account, amount: sent.append(tid)
    bank.transfer_out("X1", ("C1", "C1-EUR"), "OTHERBANKXX", "DE00123456780000000000", Decimal("20.00"), "2026-12-01T15:00:00Z", send)
    bank.transfer_out("X1", ("C1", "C1-EUR"), "OTHERBANKXX", "DE00123456780000000000", Decimal("20.00"), "2026-12-01T15:00:00Z", send)
    assert balance(bank, "C1", "C1-EUR") == Decimal("30.00")
    assert bank.read("Transfer/X1")["fields"]["state"] == "sent" and sent == ["X1"]

# The support agent: its branch only, the tax id masked to its last four characters, no writes.
with connect(open("api-key-support").read().strip()) as db:
    ada = db.get("Customer/C1", {}).to_json(False)["fields"]
    assert ada["tax_id"].endswith("9012") and "12345678" not in ada["tax_id"], ada
    # 403: no grant to write; 404: a customer of another branch is not visible.
    for call, want in [(lambda: db.write("POST", "Customer/C9", {"fields": {"name": "x", "tax_id": "x", "branch": "B1"}}), 403),
                       (lambda: db.get("Customer/C2", {}), 404)]:
        try:
            call()
            raise AssertionError("the support agent got through")
        except OliviaDbError as e:
            assert e.status == want, e
print("bank: all checks passed")
```

<!-- test: guide-bank/02-test.sh -->
```sh
OLIVIADB_CA_FILE=$PWD/server.pem python3 test_bank.py
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write tests for this bank against the local server:
    balances worked out by hand, a retried payment that posts once, an overdraft and a transfer
    that are refused without changing either account, and the support profile refused outside
    its branch and shown only the masked tax id.
    ```

## 6. Where to go from here

* **Reads for screens**: `GET Customer/C1?tree=true&each=20` reads a customer with each
  account's newest 20 entries in one call; `range` grants page through older entries
  ([native aggregates](network-api.md#native-aggregates)).
* **Events for other systems**: the change stream gives every change of every customer,
  in order, resumable (`GET /v1/changes`, [change stream](network-api.md#change-stream-cdc)).
* **Agents**: the `support` profile is enforced the same way over MCP
  ([MCP server](mcp.md)).
* **Typed code in other languages**: the `core` profile's models and queries in Rust, Java or
  TypeScript (`oliviadb codegen bank.olv --lang rust|java|ts --profile core`,
  [typed clients](typed-clients.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add standing orders to this bank: a schema change with
    a new child type of Account, a profile grant, the typed code that executes due orders
    idempotently, and tests against a local server.
    ```
