<!-- SPDX-License-Identifier: Apache-2.0 -->
# Java: transactions

A transaction is a lambda. It **reads first, then writes**; when it returns, everything it queued is
sent as one request that happens completely or not at all. When data it read changed meanwhile, it
runs again (four attempts in all). `db.transaction(work)` runs it once.

| In a transaction | What the commit depends on |
|---|---|
| `tx.get`, `tx.find`, `tx.getAll` | the node as read; a node that was not there must still not be there |
| `tx.get(.., FIELD)`, `tx.list(Type.class, parent)` | the node and everything under it |
| `tx.peek` | nothing |
| `tx.findByUnguarded`, `tx.listUnguarded`, `tx.listByUnguarded` | nothing: `get` what your decision rests on |

Writes that need no read: `tx.increment`, `tx.set`, `tx.check(target, condition[, Exception.class])`
and `tx.require(target, Customer_.WITHIN_CREDIT)`. A `require` of an `after` condition is judged on
the result of the whole transaction. The amount of `increment` has the field's type: `-1L` for a
`long` field.

[Placing an order](orders.md) is a whole program: price read, stock and order in one transaction,
repeat.

`Work.java`:

<!-- test: guide-model-java-classes/src/main/java/shop/Work.java -->
```java
package shop;

import com.oliviadb.client.model.AlreadyCommittedException;
import com.oliviadb.client.model.ConcurrentUpdateException;
import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.model.ReadAfterWriteException;
import com.oliviadb.client.model.Tx;
import com.oliviadb.client.model.TxnOptions;
import java.math.BigDecimal;
import java.util.Optional;

public final class Work {
    static BigDecimal place(EntityDb db, Tx tx, String number, String total) {
        var ann = db.ref(Customer.class, "c1");
        Customer customer = tx.get(ann); // read first
        tx.increment(ann, Customer_.OWED, new BigDecimal(total)); // then write
        tx.require(ann, Customer_.WITHIN_CREDIT);
        tx.insertUnder(ann, new Order(number, new BigDecimal(total)));
        return customer.owed;
    }

    public static void main(String[] args) {
        try (var client = Database.client()) {
            EntityDb db = Database.open(client);
            var customers = db.repository(Customer.class);
            var ann = db.ref(Customer.class, "c1");

            System.out.println("owed before " + db.runTxn(tx -> {
                return place(db, tx, "t-1", "100.00");
            }));

            // The application's own key: the same work is done once, after a restart too.
            for (int attempt = 1; attempt <= 2; attempt++) {
                try {
                    db.runTxn(TxnOptions.key("order t-2"), tx -> {
                        place(db, tx, "t-2", "10.00");
                    });
                    System.out.println("placed");
                } catch (AlreadyCommittedException done) {
                    System.out.println("already placed: " + done.result().receipts().size() + " writes");
                }
            }

            // A declared condition refuses the whole transaction.
            try {
                db.runTxn(tx -> {
                    place(db, tx, "t-3", "1000.00");
                });
            } catch (CreditExceeded refused) {
                System.out.println("refused: " + refused.getMessage());
            }

            // A stale save: somebody else wrote the node after it was read.
            Customer mine = customers.get(ann);
            Customer theirs = customers.get(ann);
            theirs.note = Optional.of("calls on Mondays");
            db.save(theirs);
            mine.note = Optional.of("prefers email");
            try {
                db.save(mine);
            } catch (ConcurrentUpdateException stale) {
                Customer fresh = customers.get(ann);
                fresh.note = Optional.of("prefers email");
                db.save(fresh);
            }
            System.out.println(customers.get(ann).note.orElseThrow());

            try {
                db.runTxn(tx -> {
                    tx.increment(ann, Customer_.OWED, BigDecimal.ONE);
                    tx.get(ann);
                });
            } catch (ReadAfterWriteException e) {
                System.out.println("read first, then write");
            }
        }
    }
}
```

<!-- test: guide-model-java-classes/04-work.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q compile exec:java -Dmain=shop.Work
```

<!-- test: guide-model-java-classes/04-work.out -->
```text
owed before 0.00
placed
already placed: 3 writes
refused: over the credit limit
prefers email
read first, then write
```

Write the body of a lambda that returns nothing in braces: `db.runTxn(tx -> tx.increment(..))` is
ambiguous to `javac`. A failed `check` or `require`, or an insert of a node that exists, is not run
again. Because the work may run more than once, send mail and take payments after the commit.

## Write only if nothing changed since the read { #if-version }

A web application reads a node in one request and writes it in a later one. Hand the version of what
you showed to the browser as the `ETag`, and give it back to the write as the second argument of `save`, `update` or `delete`: the write happens
only if the node was not written since. Otherwise it is `ConcurrentUpdateException`, and nothing is written.

* What counts is the node itself. A write of another node, of a child or of the parent does not
  refuse it.
* A node deleted and made again is refused.
* A version older than the history the server keeps is refused too (the same exception, with status 410): read again.
* The version says when the node was read. It is not a counter of the node: it moves with writes
  anywhere. Hand it back as it came, and do not compare two of them yourself.
* In a transaction that runs again, your version stays the one you gave. A run that it refuses is
  not repeated.
* It works over HTTP and over the native protocol.

<!-- test: guide-model-java-classes/src/main/java/shop/Etag.java -->
```java
package shop;

import com.oliviadb.client.model.ConcurrentUpdateException;
import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.v2.Version;
import java.util.Optional;

public final class Etag {
    /** GET: the ETag of what the page shows. */
    static String show(EntityDb db) {
        var ann = db.ref(Customer.class, "c1");
        return "\"" + db.repository(Customer.class).get(ann).version + "\"";
    }

    /** PUT with If-Match: 204, or 412 when the customer was written since the GET. */
    static int edit(EntityDb db, String note, String ifMatch) {
        var ann = db.ref(Customer.class, "c1");
        Customer customer = db.repository(Customer.class).get(ann);
        customer.note = Optional.of(note);
        try {
            db.save(customer, Version.parse(ifMatch.replace("\"", "")));
        } catch (ConcurrentUpdateException e) {
            return 412;
        }
        return 204;
    }

    public static void main(String[] args) {
        try (var client = Database.client()) {
            EntityDb db = Database.open(client);
            String etag = show(db);
            System.out.println(edit(db, "calls on Fridays", etag));
            System.out.println(edit(db, "prefers email", etag)); // the ETag from before that write
            System.out.println(edit(db, "prefers email", show(db)));
        }
    }
}
```

<!-- test: guide-model-java-classes/09-etag.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q compile exec:java -Dmain=shop.Etag
```

<!-- test: guide-model-java-classes/09-etag.out -->
```text
204
412
204
```

## Options of a transaction

| Option | Default | Effect | When to change it |
|---|---|---|---|
| `key` | none | a durable key of your application: work whose key has committed is not run again, and you are told it already committed | a thing that must happen once across restarts |
| `maxAttempts` | 4 | how often the work runs at most when the data it read changed | more for a node that many writers change |

Pass them to `runTxn`: `TxnOptions.key("order-7").maxAttempts(2)`.

## When the answer is lost

With `idempotency keep` in the profile the SDK sends every write under a key of its own and, when no
answer comes, sends the same request again. If that fails too you get `OutcomeUnknownException`, and
`db.txnResult(e.key())` says whether it committed.

Give `runTxn` your own durable key (`TxnOptions.key(..)`) to do a thing once across restarts. When the
key has a stored result, the work is not run and `runTxn` throws `AlreadyCommittedException`: **this
is the success path of a restart**, and `result()` holds a receipt for each write. The server keeps the result for
the profile's `idempotency keep`. After that it no longer knows the key, and a repeat under it runs
the work again as a new request. Where a repeat can come later than that, make it harmless in the data:
give the node that the work inserts the request's own id as its key, so that the second insert is
refused because the node exists.

## Two copies of one request at once

A key names **one set of writes**. A copy that arrives after the first has committed finds the stored
result and does not run the work (`AlreadyCommittedException`). Copies that run **at the same moment** find none, so
each runs it: when they queue the same writes, each succeeds; when they differ, for example because
the work takes the current time or makes an id itself, the later one is refused with 409
`idempotency-conflict` (`OliviaDbException.IdempotencyConflictException`).

So take such values from the request where you can, and otherwise take them before the first attempt
and store them with the record. Copies of a request each have their own, so treat a conflict whose key
has a result as done and read the record; do not answer it as a failure. Eight copies at once:

<!-- test: guide-model-java-classes/src/main/java/shop/Twice.java -->
```java
package shop;

import com.oliviadb.client.OliviaDbException;
import com.oliviadb.client.model.AlreadyCommittedException;
import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.model.TxnOptions;
import java.math.BigDecimal;
import java.time.Instant;
import java.util.concurrent.Executors;
import java.util.stream.IntStream;

public final class Twice {
    static void placeOnce(EntityDb db, String requestId, BigDecimal total) {
        var ann = db.ref(Customer.class, "c1");
        Instant at = Instant.now(); // once for this copy, not inside the work
        try {
            db.runTxn(TxnOptions.key(requestId), tx -> {
                tx.increment(ann, Customer_.OWED, total);
                tx.set(ann, Customer_.NOTE, "last order at " + at);
                tx.insertUnder(ann, new Order(requestId, total));
            });
        } catch (AlreadyCommittedException done) {
            // done earlier
        } catch (OliviaDbException.IdempotencyConflictException e) {
            if (db.txnResult(requestId).isEmpty()) {
                throw e; // not this request: the key was used for something else
            }
            // another copy of this request committed it
        }
    }

    public static void main(String[] args) throws Exception {
        try (var client = Database.client()) {
            EntityDb db = Database.open(client);
            var customers = db.repository(Customer.class);
            var ann = db.ref(Customer.class, "c1");
            BigDecimal before = customers.get(ann).owed;
            var pool = Executors.newFixedThreadPool(8);
            var copies = IntStream.range(0, 8)
                    .mapToObj(copy -> pool.submit(() -> placeOnce(db, "t-9", new BigDecimal("10.00"))))
                    .toList();
            for (var copy : copies) {
                copy.get(); // a failure of any copy is thrown here
            }
            pool.shutdown();
            System.out.println(copies.size() + " copies answered, owed went up by " + customers.get(ann).owed.subtract(before));
        }
    }
}
```

<!-- test: guide-model-java-classes/08-twice.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q compile exec:java -Dmain=shop.Twice
```

<!-- test: guide-model-java-classes/08-twice.out -->
```text
8 copies answered, owed went up by 10.00
```

A key names one request: the same conflict appears when an application reuses a key for another
request, so make the key from the request and nothing else.

A transaction that only reads still confirms what it read. With more than 100 nodes, or a dependency
on everything under a node, that needs the write scope: a read-only key gets 403.

## How large a transaction may be

A transaction within one aggregate (`txn scope aggregate`) has that aggregate as its bound. One that
writes several aggregates (`txn scope cross`) writes at most **100 records** (16 on servers before
0.7.1) unless the profile says another number; a larger one is refused with 413, `OliviaDbException.TooLargeException`, and nothing of it is written. A record here
is an aggregate record, a root node with everything below it: a root and ten of its children are one
record, ten products are ten. Say the number your largest business operation needs in the profile:

```java
@Profile(name = "app", service = "dev", settings = {"consistency strong", "txn scope cross max 50 records"}, grants = {..})
```

The profile is part of the schema: emit it again, raise the schema version and
[deploy](deploy.md). The server can also bound what profiles may ask for
([cross-aggregate transactions](../../consistency-transactions.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, turn <use case> into one `runTxn` on the OliviaDB model: read
    first, a declared condition for the rule that must hold, and the request id as the idempotency key.
    Write a test with two concurrent callers and show me that the rule holds.
    ```
