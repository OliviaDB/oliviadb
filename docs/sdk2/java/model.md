<!-- SPDX-License-Identifier: Apache-2.0 -->
# Java: the model

Your classes are what the SDK reads, writes and returns. Annotations say what the database needs to
know. A node is a record, or a class with a constructor without arguments.

| Word | Is |
|---|---|
| aggregate | a root object and everything that belongs to it: stored and guarded together |
| child | a node that belongs to one parent |
| key | what names a node among its siblings |
| address | the chain of types and keys from the root: `db.ref(Customer.class, "c1").child(Order.class, "o-1")` |

## A model with all the parts

<!-- test: guide-model-java-classes/pom.xml -->
```xml
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>shop</artifactId>
  <version>1.0</version>
  <properties>
    <maven.compiler.release>17</maven.compiler.release>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
    <oliviadb.version>0.7.1</oliviadb.version>
    <oliviadb.outputFile>schema.olv</oliviadb.outputFile>
    <schema.version>1</schema.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-client</artifactId>
      <version>${oliviadb.version}</version>
    </dependency>
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-testcontainers</artifactId>
      <version>${oliviadb.version}</version>
      <scope>test</scope>
    </dependency>
    <dependency>
      <groupId>org.junit.jupiter</groupId>
      <artifactId>junit-jupiter</artifactId>
      <version>5.13.4</version>
      <scope>test</scope>
    </dependency>
  </dependencies>
  <build>
    <plugins>
      <!-- From JDK 23 the annotation processor that writes Account_ must be named. -->
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-compiler-plugin</artifactId>
        <version>3.16.0</version>
        <configuration>
          <annotationProcessorPaths>
            <path>
              <groupId>com.olivia-db</groupId>
              <artifactId>oliviadb-client</artifactId>
              <version>${oliviadb.version}</version>
            </path>
          </annotationProcessorPaths>
        </configuration>
      </plugin>
      <plugin>
        <groupId>com.olivia-db</groupId>
        <artifactId>oliviadb-maven-plugin</artifactId>
        <version>${oliviadb.version}</version>
        <configuration>
          <schemaName>shop</schemaName>
          <schemaVersion>${schema.version}</schemaVersion>
          <outputFile>${oliviadb.outputFile}</outputFile>
          <classes>
            <class>shop.Manager</class>
            <class>shop.Customer</class>
            <class>shop.Order</class>
          </classes>
        </configuration>
      </plugin>
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-surefire-plugin</artifactId>
        <version>3.5.4</version>
      </plugin>
      <plugin>
        <groupId>org.codehaus.mojo</groupId>
        <artifactId>exec-maven-plugin</artifactId>
        <version>3.6.3</version>
        <configuration>
          <mainClass>${main}</mainClass>
        </configuration>
      </plugin>
    </plugins>
  </build>
</project>
```

`Customer.java`:

<!-- test: guide-model-java-classes/src/main/java/shop/Customer.java -->
```java
package shop;

import com.oliviadb.client.model.Children;
import com.oliviadb.client.model.Ref;
import com.oliviadb.client.v2.Version;
import com.oliviadb.client.schema.Aggregate;
import com.oliviadb.client.schema.ChildCollection;
import com.oliviadb.client.schema.Condition;
import com.oliviadb.client.schema.EntityVersion;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Index;
import com.oliviadb.client.schema.Key;
import com.oliviadb.client.schema.Profile;
import java.math.BigDecimal;
import java.util.Optional;

@Aggregate
@Index(name = "customer_by_email", fields = "email", unique = true, raises = EmailTaken.class)
@Condition(name = "within_credit", value = "after owed <= credit", raises = CreditExceeded.class)
@Profile(
        name = "app",
        service = "dev",
        settings = {"consistency strong", "idempotency keep 1d", "txn scope cross"},
        grants = {
            "get Manager/{id}",
            "insert Manager",
            "get Customer/{id}/**",
            "insert Customer",
            "update Customer/{id}",
            "insert Customer/{id}/Order",
            "list Customer/{id}/Order limit 100",
            "lookup customer_by_email -> Customer"
        })
public class Customer {
    @Key(type = "string(32)")
    String id;

    @Field(number = 1, type = "string(120)")
    Email email;

    @Field(number = 2)
    Segment segment;

    @Field(number = 3)
    Optional<Ref<Manager>> manager = Optional.empty();

    @Field(number = 4, type = "decimal(12,2)")
    BigDecimal owed;

    @Field(number = 5, type = "decimal(12,2)")
    BigDecimal credit;

    @Field(number = 6, type = "string(200)", pii = true)
    Optional<String> note = Optional.empty();

    @ChildCollection
    Children<Order> orders;

    @EntityVersion
    Version version; // the version the node was read at

    Customer() {}

    Customer(String id, Email email, Segment segment, BigDecimal credit) {
        this.id = id;
        this.email = email;
        this.segment = segment;
        this.owed = new BigDecimal("0.00");
        this.credit = credit;
    }
}
```

`Manager.java`:

<!-- test: guide-model-java-classes/src/main/java/shop/Manager.java -->
```java
package shop;

import com.oliviadb.client.schema.Aggregate;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Key;

@Aggregate
public record Manager(
        @Key(type = "string(8)") String id,
        @Field(number = 1, type = "string(80)") String name) {}
```

`Order.java`:

<!-- test: guide-model-java-classes/src/main/java/shop/Order.java -->
```java
package shop;

import com.oliviadb.client.schema.Child;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Key;
import java.math.BigDecimal;

@Child(parent = Customer.class, unique = true)
public record Order(
        @Key(type = "string(36)") String number,
        @Field(number = 1, type = "decimal(12,2)") BigDecimal total) {}
```

`Email.java`:

<!-- test: guide-model-java-classes/src/main/java/shop/Email.java -->
```java
package shop;

/** A value type: a record with one component is stored as that component. */
public record Email(String text) {
    public Email {
        if (!text.contains("@")) {
            throw new IllegalArgumentException("not an email address: " + text);
        }
    }
}
```

`Segment.java`:

<!-- test: guide-model-java-classes/src/main/java/shop/Segment.java -->
```java
package shop;

import com.oliviadb.client.schema.Code;

public enum Segment {
    @Code("R")
    RETAIL,
    @Code("B")
    BUSINESS
}
```

`CustomerContact.java`:

<!-- test: guide-model-java-classes/src/main/java/shop/CustomerContact.java -->
```java
package shop;

import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Key;
import com.oliviadb.client.schema.Projection;

/** Part of a customer, to read only. */
@Projection(Customer.class)
public record CustomerContact(
        @Key(type = "string(32)") String id,
        @Field(number = 1, type = "string(120)") Email email) {}
```

`EmailTaken.java`:

<!-- test: guide-model-java-classes/src/main/java/shop/EmailTaken.java -->
```java
package shop;

import com.oliviadb.client.model.Refusal;

public class EmailTaken extends RuntimeException {
    public EmailTaken(Refusal refusal) {
        super("another customer has this email", refusal.cause());
    }
}
```

`CreditExceeded.java`:

<!-- test: guide-model-java-classes/src/main/java/shop/CreditExceeded.java -->
```java
package shop;

import com.oliviadb.client.model.Refusal;

public class CreditExceeded extends RuntimeException {
    public CreditExceeded(Refusal refusal) {
        super("over the credit limit", refusal.cause());
    }
}
```

## The annotations

| Annotation | Says |
|---|---|
| `@Aggregate`, `@Child(parent=)` | a root type, a child type (`unique = true`: one child per key); `notFound`, `alreadyExists` name your exceptions |
| `@Key`, `@Field` | a key part, a field; `type`, `pii`. The number is the field's identity: never reuse it |
| `@ChildCollection` | the fetched children of one type; not a stored field |
| `@EntityVersion` | shows the version the node was read at |
| `@Condition(name, value, raises)` | a rule the server can check |
| `@Index(name, fields, unique, raises)` | a unique one gives `findBy` |
| `@Profile(name, service, settings, grants)` | what a principal may do |
| a record with one component | a value type, stored as the component |
| `@Code("R")` on an enum constant | the stored code |
| `@Projection(Customer.class)` | a class that reads part of a node, read only |

`Optional<X>` is an optional field, `Ref<T>` a stored reference. `String` with `@Size(max = n)` and
`BigDecimal` with `@Digits` take their sizes from Bean Validation. In a module, open the classes'
package to `com.oliviadb.client`. From JDK 23 the annotation processor must be named, as in the pom
above.

`EntityDb.open` takes every class you read or write, the projections too:

`Database.java`:

<!-- test: guide-model-java-classes/src/main/java/shop/Database.java -->
```java
package shop;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.model.EntityDb;
import java.net.URI;

final class Database {
    static OliviaDbClient client() {
        String url = System.getenv().getOrDefault("OLIVIADB_URL", "http://127.0.0.1:8443");
        return OliviaDbClient.builder(URI.create(url))
                .apiKey(System.getenv("OLIVIADB_API_KEY"))
                .build();
    }

    static EntityDb open(OliviaDbClient client) {
        return EntityDb.open(client, "shop", 1, Manager.class, Customer.class, Order.class, CustomerContact.class);
    }
}
```

## Model your domain

Say `unique = true` on a child whose key identifies it: there is one such child per parent, and you can insert it
with its own children in one transaction. Say `duplicate = true` where several children may have the same key; the
server then names each by the key and an ordinal, which is known once the insert has committed.

### What a field can hold

| Java | In the schema |
|---|---|
| `boolean`, `byte`, `short`, `int`, `long`, `double` | the type of the same size |
| `LocalDate`, `Instant`, an `enum` | `date`, `timestamp`, an enum |
| `String` | `string(n)`: give `type` or `@Size(max = n)` |
| `BigDecimal` | `decimal(p,s)`: give `type` or `@Digits` |
| `Ref<T>` | a reference to another node |
| a record with **one** component | a value type, stored as the component |
| `Optional<X>` | an optional field of `X` |

A value of several parts, such as an amount with its currency or a postal address, is not a field
type. Store its parts as fields and give the value back from a method, as `Purchase.total()` does
below. Where a node has several of them, make them children.

`db.ref(..)` returns a `com.oliviadb.client.model.Address<T>`: the address of a node. A class of
your own named `Address` needs its full name where both appear, or another name (`PostalAddress`).

### Lists across parents

An index on a child type lists the nodes of **all** parents. `listBy(field)` walks an index in its
order, so an index on `placed desc` gives the newest first; `listBy(field, value)` gives the nodes
with that value. A node in such a list does not say which parent it belongs to: keep the parent's
key in a field. Give a child that you list this way a key that is unique under its parent
(`unique = true`), and grant the index to the profile (`lookup <index> -> <aggregate>`).

`delete` removes a node with everything below it.

`Money.java`:

<!-- test: guide-model-java-classes/src/test/java/domain/Money.java -->
```java
package domain;

import java.math.BigDecimal;

/** A value of two parts is not a field type: the node stores its parts and gives the value back. */
public record Money(BigDecimal amount, String currency) {}
```

`Buyer.java`:

<!-- test: guide-model-java-classes/src/test/java/domain/Buyer.java -->
```java
package domain;

import com.oliviadb.client.schema.Aggregate;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Key;
import com.oliviadb.client.schema.Profile;

@Aggregate
@Profile(
        name = "app",
        service = "dev",
        settings = {"consistency strong", "idempotency keep 1d", "txn scope cross"},
        grants = {
            "get Buyer/{id}/**",
            "insert Buyer",
            "delete Buyer/{id}",
            "insert Buyer/{id}/Purchase",
            "lookup purchase_by_status -> Buyer",
            "lookup purchase_by_time -> Buyer"
        })
public class Buyer {
    @Key(type = "string(32)")
    String id;

    @Field(number = 1, type = "string(120)")
    String name;

    Buyer() {}

    Buyer(String id, String name) {
        this.id = id;
        this.name = name;
    }
}
```

`Purchase.java`:

<!-- test: guide-model-java-classes/src/test/java/domain/Purchase.java -->
```java
package domain;

import com.oliviadb.client.schema.Child;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Index;
import com.oliviadb.client.schema.Key;
import java.math.BigDecimal;
import java.time.Instant;

@Child(parent = Buyer.class, unique = true)
@Index(name = "purchase_by_status", fields = {"status", "placed desc"})
@Index(name = "purchase_by_time", fields = "placed desc")
public class Purchase {
    public enum Status {
        OPEN,
        PAID
    }

    @Key(type = "string(36)")
    String number;

    @Field(number = 1)
    Status status;

    @Field(number = 2)
    Instant placed;

    @Field(number = 3, type = "string(32)")
    String buyerId; // a listing across parents shows the node, not its parent: keep the key in it

    @Field(number = 4, type = "decimal(12,2)")
    BigDecimal amount;

    @Field(number = 5, type = "string(3)")
    String currency;

    Purchase() {}

    Purchase(String number, String buyerId, Instant placed, Money total) {
        this.number = number;
        this.buyerId = buyerId;
        this.status = Status.OPEN;
        this.placed = placed;
        this.amount = total.amount();
        this.currency = total.currency();
    }

    Money total() {
        return new Money(amount, currency);
    }
}
```

`DomainTest.java`:

<!-- test: guide-model-java-classes/src/test/java/domain/DomainTest.java -->
```java
package domain;

import static org.junit.jupiter.api.Assertions.assertEquals;

import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.schema.SchemaEmitter;
import com.oliviadb.testcontainers.OliviaDbServer;
import java.io.IOException;
import java.math.BigDecimal;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Instant;
import java.util.ArrayList;
import java.util.List;
import org.junit.jupiter.api.Test;

class DomainTest {
    @Test
    void theNewestAcrossAllBuyers() throws IOException {
        Path schema = Path.of("target/domain.olv");
        Files.writeString(schema, SchemaEmitter.emit("orders", 1, Buyer.class, Purchase.class));
        try (OliviaDbServer server =
                OliviaDbServer.builder().schema(schema).principal("dev").start()) {
            EntityDb db = EntityDb.open(server.http(), "orders", 1, Buyer.class, Purchase.class);
            var ten = new Money(new BigDecimal("10.00"), "EUR");
            db.insert(new Buyer("b1", "Ann"));
            db.insert(new Buyer("b2", "Bob"));
            var b1 = db.ref(Buyer.class, "b1");
            var b2 = db.ref(Buyer.class, "b2");
            db.insertUnder(b1, new Purchase("p-1", "b1", Instant.parse("2026-01-01T10:00:00Z"), ten));
            db.insertUnder(b2, new Purchase("p-2", "b2", Instant.parse("2026-01-02T10:00:00Z"), ten));
            db.insertUnder(b1, new Purchase("p-3", "b1", Instant.parse("2026-01-03T10:00:00Z"), ten));

            var purchases = db.repository(Purchase.class);
            var newest = new ArrayList<String>();
            for (Purchase p : purchases.listBy(Purchase_.PLACED).limit(2).page().items()) {
                newest.add(p.number + " of " + p.buyerId + " " + p.total().amount());
            }
            assertEquals(List.of("p-3 of b1 10.00", "p-2 of b2 10.00"), newest);

            var open = purchases.listBy(Purchase_.STATUS, Purchase.Status.OPEN).stream()
                    .map(p -> p.number)
                    .toList();
            assertEquals(List.of("p-3", "p-2", "p-1"), open);

            db.delete(b1);
            var left = purchases.listBy(Purchase_.PLACED).stream().map(p -> p.number).toList();
            assertEquals(List.of("p-2"), left);
        }
    }
}
```

## Using it

<!-- test: guide-model-java-classes/01-server.sh -->
```sh
mvn -B -q compile oliviadb:schema
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

`TryModel.java`:

<!-- test: guide-model-java-classes/src/main/java/shop/TryModel.java -->
```java
package shop;

import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.model.Ref;
import java.math.BigDecimal;
import java.util.Optional;

public final class TryModel {
    public static void main(String[] args) {
        try (var client = Database.client()) {
            EntityDb db = Database.open(client);
            db.insert(new Manager("m1", "Grace"));
            var grace = db.ref(Manager.class, "m1");

            var ann = new Customer("c1", new Email("ann@example.com"), Segment.RETAIL, new BigDecimal("500.00"));
            ann.manager = Optional.of(Ref.of(grace));
            db.insert(ann);
            db.insertUnder(ann, new Order("o-1", new BigDecimal("40.00")));

            Customer found = db.repository(Customer.class)
                    .findBy(Customer_.EMAIL, new Email("ann@example.com"))
                    .orElseThrow();
            System.out.println(found.id + " " + found.segment + " " + found.email.text());
            var manager = db.repository(Manager.class).get(found.manager.orElseThrow());
            System.out.println("manager: " + manager.name());
            var contact = db.repository(CustomerContact.class).get(db.ref(CustomerContact.class, "c1"));
            System.out.println("contact: " + contact.email().text());

            try {
                db.insert(new Customer("c2", new Email("ann@example.com"), Segment.BUSINESS, BigDecimal.ZERO));
            } catch (EmailTaken refused) {
                System.out.println("refused: " + refused.getMessage());
            }
        }
    }
}
```

<!-- test: guide-model-java-classes/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q compile exec:java -Dmain=shop.TryModel
```

<!-- test: guide-model-java-classes/02-run.out -->
```text
c1 RETAIL ann@example.com
manager: Grace
contact: ann@example.com
refused: another customer has this email
```

## Arithmetic on money

A `decimal(12,2)` field is a `java.math.BigDecimal`, so the arithmetic is Java's own and exact.
Make numbers from text, not from `double`, compare with `compareTo` (`equals` also compares the
scale), and choose the rounding where a result has more places than the field:

<!-- test: guide-money-java/Money.java -->
```java
import java.math.BigDecimal;
import java.math.RoundingMode;

public final class Money {
    public static void main(String[] args) {
        var price = new BigDecimal("19.99");
        var total = price.multiply(BigDecimal.valueOf(3)).add(new BigDecimal("4.50"));
        var net = total.multiply(new BigDecimal("0.9")).setScale(2, RoundingMode.HALF_UP); // 10% off, to the cent
        System.out.println(total + " " + net);
        var credit = new BigDecimal("50.00");
        if (net.compareTo(credit) > 0) {
            System.out.println("over the credit of " + credit);
        }
    }
}
```

<!-- test: guide-money-java/01-run.sh -->
```sh
java Money.java
```

<!-- test: guide-money-java/01-run.out -->
```text
64.47 58.02
over the credit of 50.00
```

## What is read, and when

* A `Ref` loads nothing: `get(found.manager)` reads it. A target that is gone is the target's
  not-found error.
* `ref.keys()` is the target's key as text, level by level with `/` between the levels and `,` between
  the parts of one key; a `/`, `,` or space inside a part is percent-encoded.
* The version of a node you read is the version of that read, not a counter of the node: it moves
  with writes anywhere. To refuse a later request's write when the node changed, see
  [transactions](transactions.md#if-version).
* Children are read when a `get` names them: `repo.get(address, Customer_.ORDERS)`. Iterating a
  collection that was not fetched throws `NotLoadedException`.
* A required field that an answer does not have is a decode error at the read: nothing is shown as
  zero or empty. Where your access profile hides an optional field, it reads as absent.
* Adding to or removing from a collection in memory changes nothing on the server, and a key cannot
  be changed.

## Variants: cases as subtypes

A node whose fields depend on its kind is a sealed type that names its `discriminator`, and a `@Case`
record or class for each case. The sealed type declares what all cases have. A read gives the object
of the right case, so `instanceof` tells them apart (with Java 21 also a
`switch`). A repository of a case class reads
only that case, and throws `OtherCaseException` for a node of another.

The example is a project of its own: the `pom.xml` above without the test dependencies and the schema
plugin, and one file.

<!-- test: guide-variants-java/pom.xml -->
```xml
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>parties</artifactId>
  <version>1.0</version>
  <properties>
    <maven.compiler.release>17</maven.compiler.release>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
    <oliviadb.version>0.7.1</oliviadb.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-client</artifactId>
      <version>${oliviadb.version}</version>
    </dependency>
  </dependencies>
  <build>
    <plugins>
      <!-- From JDK 23 the annotation processor that writes Party_ must be named. -->
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-compiler-plugin</artifactId>
        <version>3.16.0</version>
        <configuration>
          <annotationProcessorPaths>
            <path>
              <groupId>com.olivia-db</groupId>
              <artifactId>oliviadb-client</artifactId>
              <version>${oliviadb.version}</version>
            </path>
          </annotationProcessorPaths>
        </configuration>
      </plugin>
      <plugin>
        <groupId>org.codehaus.mojo</groupId>
        <artifactId>exec-maven-plugin</artifactId>
        <version>3.6.3</version>
        <configuration>
          <mainClass>${main}</mainClass>
        </configuration>
      </plugin>
    </plugins>
  </build>
</project>
```

`Variants.java`:

<!-- test: guide-variants-java/src/main/java/parties/Variants.java -->
```java
package parties;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.model.OtherCaseException;
import com.oliviadb.client.schema.Aggregate;
import com.oliviadb.client.schema.Case;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Key;
import com.oliviadb.client.schema.Profile;
import com.oliviadb.client.schema.SchemaEmitter;
import java.net.URI;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;

@Aggregate(discriminator = "kind")
@Profile(
        name = "app",
        service = "dev",
        settings = {"consistency strong", "idempotency keep 1d", "txn scope cross"},
        grants = {"get Party/{id}", "insert Party", "update Party/{id}"})
sealed interface Party permits Person, Company {
    String id();

    String name();
}

@Case(name = "person", code = "P")
record Person(
        @Key(type = "string(32)") String id,
        @Field(type = "string(80)") String name,
        @Field(type = "string(20)") String nick)
        implements Party {}

@Case(name = "company", code = "C")
record Company(
        @Key(type = "string(32)") String id,
        @Field(type = "string(80)") String name,
        @Field(type = "string(20)") String regNo)
        implements Party {}

public final class Variants {
    public static void main(String[] args) throws Exception {
        if (args.length > 0) {
            Files.writeString(Path.of("parties.olv"), SchemaEmitter.emit("parties", 1, Party.class));
            return;
        }
        var url = URI.create(System.getenv().getOrDefault("OLIVIADB_URL", "http://127.0.0.1:8443"));
        try (var client = OliviaDbClient.builder(url).apiKey(System.getenv("OLIVIADB_API_KEY")).build()) {
            var db = EntityDb.open(client, "parties", 1, Party.class);
            db.insert(new Person("p1", "Ann Lee", "ann"));
            db.insert(new Company("c1", "Acme", "77-1"));

            for (var id : List.of("p1", "c1")) {
                var party = db.repository(Party.class).get(db.ref(Party.class, id));
                if (party instanceof Person person) {
                    System.out.println(id + " is a person, " + person.nick());
                } else if (party instanceof Company company) {
                    System.out.println(id + " is a company, " + company.regNo());
                }
            }

            try {
                db.repository(Person.class).get(db.ref(Person.class, "c1"));
            } catch (OtherCaseException other) {
                System.out.println("c1 is not a person");
            }
        }
    }
}
```

<!-- test: guide-variants-java/01-server.sh -->
```sh
mvn -B -q compile exec:java -Dmain=parties.Variants -Dexec.args=schema
oliviadb dev parties.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-variants-java/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q compile exec:java -Dmain=parties.Variants
```

<!-- test: guide-variants-java/02-run.out -->
```text
p1 is a person, ann
c1 is a company, 77-1
c1 is not a person
```

A class that stands for
several values has more `@Case` marks and a `@Discriminator` field, and an `@UnknownCase` class is
what a value written by a newer schema is read as. `changeCase` turns a stored node into another
case.

The rules of cases:

* Field numbers are one set for the whole aggregate: the common fields, the fields of every case and
  the discriminator each take one.
* A field that several cases have belongs to the common part, declared as a method of the sealed type.
* A field of a case is required: it cannot be optional and takes no `backfill`. To add something that
  may be absent, add an optional field to the common part. A required field added to a case reads as
  the empty value of its type (`""`, 0) in the nodes written before, and code of the older version
  can no longer insert that case; `schema plan` says so.

## Objects as JSON

An entity is the database's object: besides its fields it holds its key, its version and its links to
other nodes. To answer a web request with JSON, copy the fields you publish into a type of your own (a
record) and serialize that: your response then stays the same when the model grows, and a field that
must not leave the service is never copied. The guides for [Spring Boot](../frameworks/spring-boot.md) and [plain Java](../frameworks/java.md) do so.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, model our <domain> as annotated Java classes: one aggregate per
    thing that is changed together, a condition for each rule that must always hold, and a unique index
    for each business key. Write schema.olv, start `oliviadb dev` with it and show me the schema and the
    output of one insert and one read.
    ```
