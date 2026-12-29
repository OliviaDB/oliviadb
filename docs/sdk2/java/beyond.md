<!-- SPDX-License-Identifier: Apache-2.0 -->
# Java: changes, history and agent memory

The same client that the model uses also follows changes, reads the past and keeps an agent's memory
and state. These are calls of the client, beside your classes.

| You want | Call | Needs |
|---|---|---|
| to hear of each change | the change stream under a path | a `watch` grant for the path |
| the data as they were | a read with `as_of`, a version or an RFC 3339 time | `as_of allowed` in the profile; versions are kept for the schema's `history` |
| what an agent was told about somebody | `remember`, `recall` | a key with `write`, `read` |
| a document an agent keeps between runs | state: put, get, search | a key with `write`, `read` |

The classes are those of [the first ten minutes](start.md), with `as_of allowed` and one more grant,
`watch Account/{id}/**`.

??? example "pom.xml"

    <!-- test: guide-beyond-java/pom.xml -->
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
              <mainClass>bank.Beyond</mainClass>
            </configuration>
          </plugin>
        </plugins>
      </build>
    </project>
    ```

??? example "Account.java"

    <!-- test: guide-beyond-java/src/main/java/bank/Account.java -->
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
            settings = {"consistency strong, as_of allowed", "idempotency keep 1d"},
            grants = {"get Account/{id}/**", "insert Account", "update Account/{id}", "insert Account/{id}/Posting",
                "watch Account/{id}/**"})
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

??? example "Posting.java"

    <!-- test: guide-beyond-java/src/main/java/bank/Posting.java -->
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

??? example "InsufficientFunds.java"

    <!-- test: guide-beyond-java/src/main/java/bank/InsufficientFunds.java -->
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

## The server

<!-- test: guide-beyond-java/01-server.sh -->
```sh
mvn -B -q compile oliviadb:schema
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

## The program

`Beyond.java`:

<!-- test: guide-beyond-java/src/main/java/bank/Beyond.java -->
```java
package bank;

import com.oliviadb.client.ChangeEvents;
import com.oliviadb.client.Fact;
import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.v2.Version;
import java.math.BigDecimal;
import java.net.URI;
import java.util.List;
import java.util.Map;

public final class Beyond {
    public static void main(String[] args) {
        String url = System.getenv().getOrDefault("OLIVIADB_URL", "http://127.0.0.1:8443");
        try (var client = OliviaDbClient.builder(URI.create(url))
                .apiKey(System.getenv("OLIVIADB_API_KEY"))
                .build()) {
            EntityDb db = EntityDb.open(client, "bank", 1, Account.class, Posting.class);
            var ann = db.ref(Account.class, "A-1");
            var accounts = db.repository(Account.class);

            // Changes: open the stream, then write. Each event is one committed change.
            Version version;
            try (ChangeEvents stream = client.changeStream(List.of("Account/A-1"), "now")) {
                version = db.insert(new Account("A-1", "Ann", new BigDecimal("100.00"))).version();
                var change = stream.next().data();
                System.out.println("changed: " + change.get("op").asText() + " " + change.get("path").asText());
            }

            // History: the version of a write reads the state at that moment.
            Account account = accounts.get(ann);
            account.balance = new BigDecimal("70.00");
            db.save(account);
            var then = client.request("GET", "/v1/aggregates/Account/A-1?as_of=" + version, null);
            System.out.println("balance then: " + then.get("fields").get("balance").asText()
                    + " now: " + accounts.get(ann).balance);

            // Agent memory: what was said about a person, recalled within a token budget.
            client.remember("support-1", "Ann prefers email.", "support-1-1", List.of(),
                    List.of(new Fact("Ann", "contact", "email")));
            System.out.println("recalled: "
                    + client.recall("How should we contact Ann?", 200).text().contains("email"));

            // Agent state: a document an agent keeps between runs.
            var space = List.of("support", "ann");
            client.statePut(space, "case", Map.of("step", "waiting for the customer"), null, null);
            System.out.println("state: " + client.stateGet(space, "case").get("value").get("step").asText());
        }
    }
}
```

<!-- test: guide-beyond-java/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q compile exec:java
```

<!-- test: guide-beyond-java/02-run.out -->
```text
changed: insert Account/A-1
balance then: 100.00 now: 70.00
recalled: true
state: waiting for the customer
```

## More of each

* **Changes.** An event carries the change (`op`, `path`, the values the profile lets you see) and its
  position: keep the position and open the stream there to miss nothing
  ([the change stream](../../network-api.md)). Events are those of committed transactions.
* **History.** `repo.list(parent)` takes `as_of` too, with the version of any receipt
  ([reads as of a version](../../network-api.md)). A version older than the history kept is a 410.
* **Memory** has corrections, recall as of a moment, erasure of a person, teams and more
  ([agent memory](../../agent-memory.md)); **state** has lists, search, expiry and revisions
  ([agent state](../../agent-memory.md)).
  Where you have a private and a tenant document of one key, `stateDelete(ns, key, false, "tenant")` deletes that one.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add to our service: a worker that follows the changes under
    <path> and keeps its position, and a read of <entity> as it was at a given time. Grant exactly
    what they need in the profile, and show me the output of a run.
    ```
