<!-- SPDX-License-Identifier: Apache-2.0 -->
# Java: repositories and queries

A **repository** reads the objects of one class; the handle `db` writes them. A class of your own may
extend `Repository<T>`. This page goes on from [the model](model.md).

## Reading

| Call | Gives |
|---|---|
| `find(address)` | `Optional` of the object |
| `get(address)` | the object, or your `notFound` exception (else `NotFoundException`) |
| `get(address, Customer_.ORDERS)` | with the children named, at one version |
| `getAll(addresses)` | in their order; a missing one is not found. Over 100 are several requests |
| `list()`, `list(parent)` | a `Listing` |
| `findBy(field, value)` | by a unique index: `Optional` |
| `listBy(field, value)` | by an index that is not unique: a `Listing` |

## Listings

A listing is read page by page as it is iterated (`for`, `stream()`); `page()` reads one. Each option
returns a new listing: `from(key)`, `to(key)` (both inclusive), `where(Order_.TOTAL.ge(x))`,
`limit(n)` (of one page), `descending()`, `after(page.cursor())`, `asOf(version)` (the profile must say
`as_of allowed`), `snapshot(Snapshot.REQUIRED)`. A walk never stops short without an error.

`descending()` turns a listing by key around. An index listing (`listBy`) comes in the order of the
index itself (a part declared `desc` in the index runs from the highest), and `descending()` on it is
refused with 400.

`Queries.java`:

<!-- test: guide-model-java-classes/src/main/java/shop/Queries.java -->
```java
package shop;

import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.model.NotLoadedException;
import java.math.BigDecimal;
import java.util.List;
import java.util.stream.StreamSupport;

public final class Queries {
    static List<String> numbers(Iterable<Order> orders) {
        return StreamSupport.stream(orders.spliterator(), false).map(Order::number).toList();
    }

    public static void main(String[] args) {
        try (var client = Database.client()) {
            EntityDb db = Database.open(client);
            var customers = db.repository(Customer.class);
            var orders = db.repository(Order.class);
            var ann = db.ref(Customer.class, "c1");

            db.insertUnder(ann, new Order("o-2", new BigDecimal("15.00")));
            db.insertUnder(ann, new Order("o-3", new BigDecimal("99.00")));
            db.insertUnder(ann, new Order("o-4", new BigDecimal("7.00")));

            // One node, or none; with its children; several at once.
            System.out.println(customers.find(db.ref(Customer.class, "nobody")).isPresent());
            System.out.println(numbers(customers.get(ann, Customer_.ORDERS).orders));
            var two = orders.getAll(List.of(ann.child(Order.class, "o-3"), ann.child(Order.class, "o-1")));
            System.out.println(numbers(two));

            // Children are read only when asked for.
            try {
                numbers(customers.get(ann).orders);
            } catch (NotLoadedException e) {
                System.out.println("orders were not fetched");
            }

            // Listings: iterate for all, page() for one page.
            var listing = orders.list(ann);
            System.out.println(numbers(listing.from("o-2").to("o-3")));
            System.out.println(numbers(listing.where(Order_.TOTAL.ge(new BigDecimal("15.00")))));
            var page = listing.descending().limit(2).page();
            System.out.println(numbers(page.items()) + " " + page.hasMore());
            System.out.println(numbers(listing.descending().limit(2).after(page.cursor()).page().items()));
        }
    }
}
```

<!-- test: guide-model-java-classes/03-queries.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q compile exec:java -Dmain=shop.Queries
```

<!-- test: guide-model-java-classes/03-queries.out -->
```text
false
[o-1, o-2, o-3, o-4]
[o-3, o-1]
orders were not fetched
[o-2, o-3]
[o-1, o-2, o-3]
[o-4, o-3] true
[o-2, o-1]
```

## Writing

| Call | Does |
|---|---|
| `insert(entity)`, `insertUnder(parent, entity)` | a new root, a new child |
| `save(entity)` | sends the changed fields; refused if the node changed since it was read |
| `update(before, after)` | the same for two records |
| `saveByField(entity)` | guards only the changed fields: two writers of different fields both succeed, and no rule between two fields holds |
| `delete(entity or address)` | the node; with an object, guarded like `save` |

`delete` removes a node with everything below it, children that somebody added after
you read it included. To be refused in that case, read the node with `fetch` and delete it in one
[transaction](transactions.md). Inserts and saves write one node each.
`delete` needs its own grant in the profile (`delete Buyer/{id}`). A child collection that was not
fetched throws `NotLoadedException` when read, and there is no call that asks beforehand: give a view
what you fetched. Every write returns a `Receipt`
(`address`, `version`, `outcome`, `replayed`, `value`). A mutable object is refreshed from it; for a
record the receipt's `value` is the new object and the old one is stale
(`StaleEntityException` at the next `save`). For many inserts in one request, queue them in a
[transaction](transactions.md).

Calls block; where many wait, run them on virtual threads. Counts, sums, search, change streams and
agent memory are not calls on your classes: use the generated client or the client's own methods
beside the model, on the same connection ([typed clients](../../typed-clients.md),
[queries](../../queries.md)).

[Changes, history and agent memory](beyond.md) has tested examples of the calls beside the model.

## A page cursor as text

A cursor is opaque text: a web service hands it out and takes it back.

```java
import com.oliviadb.client.v2.Cursor;

String next = page.cursor() == null ? null : page.cursor().text();   // into the answer of your service
listing = listing.after(new Cursor(after));                          // and back from ?after=
```

A cursor belongs to its listing: the same parent, node, index and values, `from` and `to`, order and
condition; only `limit` may differ. A cursor of another customer's orders, of another index or of the
opposite order, a text that was cut or changed, and a made-up or empty text all raise `InvalidCursorException` (an `IllegalArgumentException`) before
anything is sent. The caller sent it, so answer 400. A condition with a value computed anew for each
request (a moment counted from now) makes another listing each time: carry that value from the first
page to the later ones.

The checksum in the text catches mistakes and is no signature. A cursor can be read (it is base64url)
and can hold keys of the listing: the key the next page starts behind. It grants nothing, since the
server checks every request against the profile. Where a caller of your service must not alter the
position, sign the text and check the signature before you give it to `after`. A signature does not
hide the text: keep the cursor on your server, or encrypt it, where its keys are not for the caller.

<!-- test: guide-model-java-classes/src/main/java/shop/SignedCursor.java -->
```java
package shop;

import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.MessageDigest;
import java.util.Base64;
import java.util.Optional;
import javax.crypto.Mac;
import javax.crypto.spec.SecretKeySpec;

public final class SignedCursor {
    static String sign(String cursor, byte[] key) throws GeneralSecurityException {
        var mac = Mac.getInstance("HmacSHA256");
        mac.init(new SecretKeySpec(key, "HmacSHA256"));
        byte[] tag = mac.doFinal(cursor.getBytes(StandardCharsets.UTF_8));
        return cursor + "~" + Base64.getUrlEncoder().withoutPadding().encodeToString(tag);
    }

    /** The cursor's text, or empty when the signature is not of it. */
    static Optional<String> open(String signed, byte[] key) throws GeneralSecurityException {
        String cursor = signed.substring(0, Math.max(0, signed.lastIndexOf('~')));
        boolean ours = MessageDigest.isEqual(
                sign(cursor, key).getBytes(StandardCharsets.UTF_8), signed.getBytes(StandardCharsets.UTF_8));
        return ours ? Optional.of(cursor) : Optional.empty();
    }

    public static void main(String[] args) throws GeneralSecurityException {
        byte[] key = "32 bytes from your secret store.".getBytes(StandardCharsets.UTF_8);
        String signed = sign("the text of page.cursor()", key);
        System.out.println(open(signed, key).orElse("refused"));
        System.out.println(open("T" + signed.substring(1), key).orElse("refused"));
    }
}
```

<!-- test: guide-model-java-classes/09-cursor.sh -->
```sh
mvn -B -q compile exec:java -Dmain=shop.SignedCursor
```

<!-- test: guide-model-java-classes/09-cursor.out -->
```text
the text of page.cursor()
refused
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write a Repository class for <aggregate> on the OliviaDB model:
    the reads our screens need, an index for each lookup by business key and a paged listing for each
    list. Add a test with OliviaDbServer and show me its output.
    ```
