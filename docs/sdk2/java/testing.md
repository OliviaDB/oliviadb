<!-- SPDX-License-Identifier: Apache-2.0 -->
# Java: testing

Test against a real server: conditions, guards and indexes run in the server, so a mock would test
nothing. The module `oliviadb-testcontainers` starts one.

| Way | Needs | Use it for |
|---|---|---|
| `OliviaDbServer` | the `oliviadb-server` binary (`binary(..)` or `OLIVIADB_SERVER_BIN`) and `openssl` | fast tests; the data are in memory |
| `OliviaDbContainer` | Docker | CI and tests of a released image |
| `oliviadb dev` | the `oliviadb` command | your own machine, by hand ([start](start.md)) |

`principal` must be the service your profile names. The test writes the schema from the classes, as
the build does. For the classes of [the model](model.md):

`CreditTest.java`:

<!-- test: guide-model-java-classes/src/test/java/shop/CreditTest.java -->
```java
package shop;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;

import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.schema.SchemaEmitter;
import com.oliviadb.testcontainers.OliviaDbServer;
import java.io.IOException;
import java.math.BigDecimal;
import java.nio.file.Files;
import java.nio.file.Path;
import org.junit.jupiter.api.Test;

class CreditTest {
    @Test
    void anOrderOverTheLimitChangesNothing() throws IOException {
        Path schema = Path.of("target/test-schema.olv");
        Files.writeString(schema, SchemaEmitter.emit("shop", 1, Manager.class, Customer.class, Order.class));
        try (OliviaDbServer server =
                OliviaDbServer.builder().schema(schema).principal("dev").start()) {
            EntityDb db = EntityDb.open(server.http(), "shop", 1, Manager.class, Customer.class, Order.class);
            var ann = db.ref(Customer.class, "c1");
            db.insert(new Customer("c1", new Email("ann@example.com"), Segment.RETAIL, new BigDecimal("50.00")));

            var total = new BigDecimal("60.00");
            assertThrows(CreditExceeded.class, () -> db.runTxn(tx -> {
                tx.increment(ann, Customer_.OWED, total);
                tx.require(ann, Customer_.WITHIN_CREDIT);
                tx.insertUnder(ann, new Order("o-1", total));
            }));

            Customer customer = db.repository(Customer.class).get(ann, Customer_.ORDERS);
            assertEquals(new BigDecimal("0.00"), customer.owed);
            assertEquals(false, customer.orders.iterator().hasNext());
        }
    }
}
```

<!-- test: guide-model-java-classes/06-test.sh -->
```sh
OLIVIADB_SERVER_BIN=$(command -v oliviadb-server) mvn -B -q test
```

## With Docker only

`OliviaDbContainer` takes the place of `OliviaDbServer`: no binary and no `openssl`. The rest of the
test is the same.

```java
try (var server = new OliviaDbContainer("ghcr.io/oliviadb/oliviadb:0.7.1")
        .withSchema(schema)              // the file the test wrote
        .withKey("dev", Map.of())) {     // the principal your profile names
    server.start();
    EntityDb db = EntityDb.open(server.http("dev"), "shop", 1, Manager.class, Customer.class, Order.class);
    // ...
}
```

The imports are `com.oliviadb.testcontainers.OliviaDbContainer` and `java.util.Map`.

[Testing](../../testing.md) has the container's options, fixtures, tenants and the Spring Boot
`@ServiceConnection`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add tests with OliviaDbServer for each rule our model must
    keep: one that breaks the rule and checks that nothing changed, and one with two writers at once.
    Run them and show me the output.
    ```
