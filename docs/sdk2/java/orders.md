<!-- SPDX-License-Identifier: Apache-2.0 -->
# Java: placing an order

One transaction takes stock from a product and records the order under its customer: it reads the
price and the delivery address, refuses when the stock is short, and does its work once however often
the request is sent. The page is a whole program.

## Money and addresses

An amount with its currency and a postal address are values of several parts, and a field holds one
part. Keep the parts as fields, and give the classes a record of their own for the value, made by a
method. The rest of the program passes `Money` and `PostalAddress` around and never the parts.

<!-- test: guide-orders-java/src/main/java/shop/Money.java -->
```java
package shop;

import java.math.BigDecimal;

public record Money(BigDecimal amount, String currency) {
    Money times(int n) {
        return new Money(amount.multiply(BigDecimal.valueOf(n)), currency);
    }

    @Override
    public String toString() {
        return amount.toPlainString() + " " + currency;
    }
}
```

<!-- test: guide-orders-java/src/main/java/shop/PostalAddress.java -->
```java
package shop;

public record PostalAddress(String street, String city, String postcode) {}
```

(`PostalAddress`, not `Address`: `db.ref(..)` returns the model's `Address`.)

## The classes

`pom.xml`:

<!-- test: guide-orders-java/pom.xml -->
```xml
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>orders</artifactId>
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
  </dependencies>
  <build>
    <plugins>
      <!-- From JDK 23 the annotation processor that writes Product_ must be named. -->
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
            <class>shop.Product</class>
            <class>shop.Customer</class>
            <class>shop.Order</class>
          </classes>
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

<!-- test: guide-orders-java/src/main/java/shop/Product.java -->
```java
package shop;

import com.oliviadb.client.schema.Aggregate;
import com.oliviadb.client.schema.Condition;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Key;
import com.oliviadb.client.schema.Profile;
import java.math.BigDecimal;

@Aggregate
@Condition(name = "in_stock", value = "after stock >= 0", raises = OutOfStock.class)
@Profile(
        name = "app",
        service = "dev",
        settings = {"consistency strong", "idempotency keep 1d", "txn scope cross"},
        grants = {
            "get Product/{sku}",
            "insert Product",
            "update Product/{sku}",
            "get Customer/{id}",
            "insert Customer",
            "insert Customer/{id}/Order",
            "list Customer/{id}/Order limit 100"
        })
public class Product {
    @Key(type = "string(20)")
    String sku;

    @Field(number = 1, type = "decimal(10,2)")
    BigDecimal priceAmount;

    @Field(number = 2, type = "string(3)")
    String priceCurrency;

    @Field(number = 3)
    long stock;

    Product() {}

    Product(String sku, Money price, long stock) {
        this.sku = sku;
        this.priceAmount = price.amount();
        this.priceCurrency = price.currency();
        this.stock = stock;
    }

    Money price() {
        return new Money(priceAmount, priceCurrency);
    }
}
```

<!-- test: guide-orders-java/src/main/java/shop/Customer.java -->
```java
package shop;

import com.oliviadb.client.schema.Aggregate;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Key;

@Aggregate
public class Customer {
    @Key(type = "string(20)")
    String id;

    @Field(number = 1, type = "string(80)")
    String street;

    @Field(number = 2, type = "string(40)")
    String city;

    @Field(number = 3, type = "string(12)")
    String postcode;

    Customer() {}

    Customer(String id, PostalAddress address) {
        this.id = id;
        this.street = address.street();
        this.city = address.city();
        this.postcode = address.postcode();
    }

    PostalAddress address() {
        return new PostalAddress(street, city, postcode);
    }
}
```

The order keeps the price and the address as they were when it was placed. Its key is the id of the
request that placed it, so one request can never make two orders.

<!-- test: guide-orders-java/src/main/java/shop/Order.java -->
```java
package shop;

import com.oliviadb.client.schema.Child;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Key;
import java.math.BigDecimal;

@Child(parent = Customer.class, unique = true)
public record Order(
        @Key(type = "string(36)") String id,
        @Field(number = 1, type = "string(20)") String sku,
        @Field(number = 2) int quantity,
        @Field(number = 3, type = "decimal(12,2)") BigDecimal totalAmount,
        @Field(number = 4, type = "string(3)") String totalCurrency,
        @Field(number = 5, type = "string(80)") String street,
        @Field(number = 6, type = "string(40)") String city,
        @Field(number = 7, type = "string(12)") String postcode) {

    static Order of(String id, String sku, int quantity, Money total, PostalAddress to) {
        return new Order(id, sku, quantity, total.amount(), total.currency(), to.street(), to.city(), to.postcode());
    }

    Money total() {
        return new Money(totalAmount, totalCurrency);
    }

    PostalAddress shipTo() {
        return new PostalAddress(street, city, postcode);
    }
}
```

<!-- test: guide-orders-java/src/main/java/shop/OutOfStock.java -->
```java
package shop;

import com.oliviadb.client.model.Refusal;

public class OutOfStock extends RuntimeException {
    public OutOfStock(Refusal refusal) {
        super("not enough stock at " + refusal.address(), refusal.cause());
    }
}
```

## The transaction

`tx.peek` reads without making the transaction depend on what it read: other orders for the same
product go on changing its stock, and this one does not run again for that. The stock is not taken
from the peeked value: `tx.increment` subtracts on the server and the condition `in_stock` is judged
on the result, so two buyers cannot take the last piece. The price is the one at the moment of the
read. Where an order must carry the price that holds when it commits, read with `tx.get`: a change of
the product before the commit then runs the work again.

`TxnOptions.key(requestId)` makes a repeat of the request find the stored result
(`AlreadyCommittedException`) instead of ordering again. The server keeps it for the profile's
`idempotency keep`; a repeat after that is refused all the same, because the order's key exists.

<!-- test: guide-orders-java/src/main/java/shop/Place.java -->
```java
package shop;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.model.AlreadyCommittedException;
import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.model.TxnOptions;
import java.math.BigDecimal;
import java.net.URI;

public final class Place {
    static void order(EntityDb db, String requestId, String customerId, String sku, int quantity) {
        var customer = db.ref(Customer.class, customerId);
        var product = db.ref(Product.class, sku);
        db.runTxn(TxnOptions.key(requestId), tx -> {
            Product p = tx.peek(product);
            Customer c = tx.peek(customer);
            tx.increment(product, Product_.STOCK, -(long) quantity);
            tx.require(product, Product_.IN_STOCK);
            tx.insertUnder(
                    customer, Order.of(requestId, sku, quantity, p.price().times(quantity), c.address()));
        });
    }

    static void request(EntityDb db, String requestId, int quantity) {
        try {
            order(db, requestId, "ann", "tea", quantity);
            System.out.println(requestId + ": ordered");
        } catch (AlreadyCommittedException e) {
            System.out.println(requestId + ": already done");
        } catch (OutOfStock e) {
            System.out.println(requestId + ": " + e.getMessage());
        }
    }

    public static void main(String[] args) {
        String url = System.getenv().getOrDefault("OLIVIADB_URL", "http://127.0.0.1:8443");
        try (var client = OliviaDbClient.builder(URI.create(url))
                .apiKey(System.getenv("OLIVIADB_API_KEY"))
                .build()) {
            EntityDb db = EntityDb.open(client, "shop", 1, Product.class, Customer.class, Order.class);
            db.insert(new Product("tea", new Money(new BigDecimal("4.50"), "EUR"), 5));
            db.insert(new Customer("ann", new PostalAddress("1 Harbour Road", "Porto", "4000-001")));

            request(db, "r-1", 3);
            request(db, "r-1", 3); // the same request again
            request(db, "r-2", 3); // two are left

            var ann = db.ref(Customer.class, "ann");
            for (Order o : db.repository(Order.class).list(ann)) {
                System.out.println(o.id() + " " + o.total() + " to " + o.shipTo().city());
            }
            System.out.println("stock " + db.repository(Product.class).get(db.ref(Product.class, "tea")).stock);
        }
    }
}
```

## Run it

<!-- test: guide-orders-java/01-server.sh -->
```sh
mvn -B -q compile oliviadb:schema
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-orders-java/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q compile exec:java -Dmain=shop.Place
```

<!-- test: guide-orders-java/02-run.out -->
```text
r-1: ordered
r-1: already done
r-2: not enough stock at Product/tea
r-1 13.50 EUR to Porto
stock 2
```

Stop the server with `kill $(cat oliviadb.pid)`.

The same classes run on [the embedded database](../../embedded-aggregates.md#your-classes-on-the-embedded-database)
in your own process. [Transactions](transactions.md) has the rest of what a transaction can do.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, make <this order or booking step> one transaction of the
    OliviaDB model that checks the stock in the write and is safe to repeat under the request id.
    Write a test that sends the same request twice and one that asks for more than there is.
    ```
