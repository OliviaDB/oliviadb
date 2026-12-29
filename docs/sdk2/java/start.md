<!-- SPDX-License-Identifier: Apache-2.0 -->
# Java: ten minutes to a first object

You write two classes, start a development server with the schema they give, and run a program that
saves an account, withdraws money in a transaction and is refused when the balance would go below
zero.

You need Java 17 or later, Maven and the OliviaDB binaries `oliviadb` and `oliviadb-server` on your `PATH`
(from a release archive, Homebrew or a source build: [run the server](../../run.md)).

## 1. The project

`pom.xml`: the client, the annotation processor (it writes the typed constants `Account_`), and the
plugin that writes the schema from the classes.

<!-- test: guide-model-java/pom.xml -->
```xml
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>bank</artifactId>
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
          <schemaName>bank</schemaName>
          <schemaVersion>1</schemaVersion>
          <outputFile>schema.olv</outputFile>
          <classes>
            <class>bank.Account</class>
            <class>bank.Posting</class>
          </classes>
        </configuration>
      </plugin>
      <plugin>
        <groupId>org.codehaus.mojo</groupId>
        <artifactId>exec-maven-plugin</artifactId>
        <version>3.6.3</version>
        <configuration>
          <mainClass>bank.App</mainClass>
        </configuration>
      </plugin>
    </plugins>
  </build>
</project>
```

## 2. The classes

In `src/main/java/bank/`. An **aggregate** is a root object with its key; a **child** belongs to one
parent and is stored with it. `funds` is a **condition** the server checks on a write that asks for
it, and `raises` is the exception your program gets when it refuses. The **profile** says what the
program may do; `dev` is the principal of the key below. The `number` of a `@Field` is the field's identity in the stored
data: give each field of a class its own, and never reuse one.

`Account.java`:

<!-- test: guide-model-java/src/main/java/bank/Account.java -->
```java
package bank;

import com.oliviadb.client.model.Children;
import com.oliviadb.client.schema.Aggregate;
import com.oliviadb.client.schema.ChildCollection;
import com.oliviadb.client.schema.Condition;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Key;
import com.oliviadb.client.schema.Profile;
import java.math.BigDecimal;

@Aggregate
@Condition(name = "funds", value = "after balance >= 0", raises = InsufficientFunds.class)
@Profile(
        name = "app",
        service = "dev",
        settings = {"consistency strong", "idempotency keep 1d"},
        grants = {"get Account/{id}/**", "insert Account", "update Account/{id}", "insert Account/{id}/Posting"})
public class Account {
    @Key(type = "string(12)")
    String number;

    @Field(number = 1, type = "string(80)")
    String owner;

    @Field(number = 2, type = "decimal(12,2)")
    BigDecimal balance;

    @ChildCollection
    Children<Posting> postings;

    Account() {}

    Account(String number, String owner, BigDecimal balance) {
        this.number = number;
        this.owner = owner;
        this.balance = balance;
    }
}
```

`Posting.java`:

<!-- test: guide-model-java/src/main/java/bank/Posting.java -->
```java
package bank;

import com.oliviadb.client.schema.Child;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Key;
import java.math.BigDecimal;

@Child(parent = Account.class, unique = true)
public record Posting(
        @Key(type = "string(36)") String ref,
        @Field(number = 1, type = "decimal(12,2)") BigDecimal amount) {}
```

`InsufficientFunds.java`:

<!-- test: guide-model-java/src/main/java/bank/InsufficientFunds.java -->
```java
package bank;

import com.oliviadb.client.model.Refusal;

/** What the condition {@code funds} raises when it refuses a write. */
public class InsufficientFunds extends RuntimeException {
    public InsufficientFunds(Refusal refusal) {
        super("insufficient funds", refusal.cause());
    }
}
```

## 3. The server

The first command compiles the classes and writes `schema.olv` from them. The second starts a server
for this machine only, with that schema and a key in `oliviadb-dev/api-key`. It runs in the
background; `kill $(cat oliviadb.pid)` stops it.

<!-- test: guide-model-java/01-server.sh -->
```sh
mvn -B -q compile oliviadb:schema
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

`oliviadb dev` is for your own machine: plain HTTP on the loopback address. For a server that others
reach, see [connect](../../connect.md) and [run the server](../../run.md).

### With Docker only

The image holds the server, so you need no `oliviadb` command. After `mvn -B -q compile
oliviadb:schema`, this starts a server with your schema, a new key for the principal `dev`, and
copies the certificate the server made. `docker rm -f oliviadb` removes it with its data.

```sh
export OLIVIADB_API_KEY=$(openssl rand -hex 24)
docker run -d --name oliviadb -p 127.0.0.1:8443:8443 \
  -e OLIVIADB_API_KEY -e OLIVIADB_PRINCIPAL=dev -e OLIVIADB_DEMO=0 \
  -e OLIVIADB_SCHEMA=/schema.olv -v "$PWD/schema.olv:/schema.olv:ro" \
  ghcr.io/oliviadb/oliviadb:0.7.1
until docker cp oliviadb:/data/tls/server.pem server.pem 2>/dev/null &&
  curl -fs --cacert server.pem -o /dev/null https://localhost:8443/readyz; do sleep 0.5; done
export OLIVIADB_URL=https://localhost:8443
```

The server speaks TLS, so add one line to the client builder of the program below, and run it in the
same shell:

```java
.caFile(java.nio.file.Path.of("server.pem"))
```

## 4. The program

`App.java`:

<!-- test: guide-model-java/src/main/java/bank/App.java -->
```java
package bank;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.model.Tx;
import java.math.BigDecimal;
import java.net.URI;
import java.util.ArrayList;

public final class App {
    public static void main(String[] args) {
        String url = System.getenv().getOrDefault("OLIVIADB_URL", "http://127.0.0.1:8443");
        try (var client = OliviaDbClient.builder(URI.create(url))
                .apiKey(System.getenv("OLIVIADB_API_KEY"))
                .build()) {
            run(EntityDb.open(client, "bank", 1, Account.class, Posting.class));
        }
    }

    static void run(EntityDb db) {
        var accounts = db.repository(Account.class);
        var ann = db.ref(Account.class, "A-1"); // an address: nothing is read yet

        db.insert(new Account("A-1", "Ann", new BigDecimal("100.00")));

        Account account = accounts.get(ann);
        account.owner = "Ann Baker";
        db.save(account); // refused if somebody else changed the account since it was read

        db.runTxn(tx -> {
            withdraw(tx, db, new BigDecimal("30.00"), "p-1");
        });
        try {
            db.runTxn(tx -> {
                withdraw(tx, db, new BigDecimal("500.00"), "p-2");
            });
        } catch (InsufficientFunds refused) {
            System.out.println("refused: " + refused.getMessage());
        }

        Account read = accounts.get(ann, Account_.POSTINGS);
        var postings = new ArrayList<String>();
        for (Posting p : read.postings) {
            postings.add(p.ref() + " " + p.amount());
        }
        System.out.println(read.owner + " " + read.balance + " " + postings);
    }

    static void withdraw(Tx tx, EntityDb db, BigDecimal amount, String ref) {
        var ann = db.ref(Account.class, "A-1");
        tx.increment(ann, Account_.BALANCE, amount.negate());
        tx.require(ann, Account_.FUNDS); // balance >= 0 after the transaction, or nothing is written
        tx.insertUnder(ann, new Posting(ref, amount.negate()));
    }
}
```

<!-- test: guide-model-java/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q compile exec:java
```

It prints:

<!-- test: guide-model-java/02-run.out -->
```text
refused: insufficient funds
Ann Baker 70.00 [p-1 -30.00]
```

What happened:

* `insert` created the account. A second run is refused as "already exists": the development server
  keeps its data in `oliviadb-dev/data`.
* `save` sent the one field that changed, on the condition that the node was as read.
* `runTxn` sent the balance change, the condition and the new posting as one request. The second
  withdrawal broke `funds`, so nothing of it was written.
* The last read fetched the account with its postings.

The release is the `oliviadb.version` property of the pom.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add OliviaDB to this Java project: model our <entity> and its
    children with the annotations of com.oliviadb.client.schema, write schema.olv with the Maven plugin,
    start `oliviadb dev` with it, and add a test with OliviaDbServer that inserts, saves and reads one
    object. Run the test and show me its output.
    ```
