<!-- SPDX-License-Identifier: Apache-2.0 -->
# Quarkus

A Quarkus application with [your classes as the model](../java/model.md). No extension is needed: two
producer methods give the client and the `EntityDb` to CDI. This page builds a small bank: accounts, a
withdrawal that is done once however often it is sent, a transfer in one transaction, paged postings
and a test.

Java 21 or later, Maven, and the `oliviadb` and `oliviadb-server` binaries on your `PATH`
([run the server](../../run.md): release archive, Homebrew or source build).

## 1. The build

<!-- test: guide-quarkus/pom.xml -->
```xml
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>bank</artifactId>
  <version>1.0</version>
  <properties>
    <maven.compiler.release>21</maven.compiler.release>
    <maven.compiler.parameters>true</maven.compiler.parameters>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
    <quarkus.version>4.0.2</quarkus.version>
    <oliviadb.version>0.7.1</oliviadb.version>
  </properties>
  <dependencyManagement>
    <dependencies>
      <dependency>
        <groupId>io.quarkus.platform</groupId>
        <artifactId>quarkus-bom</artifactId>
        <version>${quarkus.version}</version>
        <type>pom</type>
        <scope>import</scope>
      </dependency>
    </dependencies>
  </dependencyManagement>
  <dependencies>
    <dependency>
      <groupId>io.quarkus</groupId>
      <artifactId>quarkus-rest-jackson</artifactId>
    </dependency>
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
      <groupId>io.quarkus</groupId>
      <artifactId>quarkus-junit</artifactId>
      <scope>test</scope>
    </dependency>
    <dependency>
      <groupId>io.rest-assured</groupId>
      <artifactId>rest-assured</artifactId>
      <scope>test</scope>
    </dependency>
  </dependencies>
  <build>
    <plugins>
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-compiler-plugin</artifactId>
        <version>3.14.0</version>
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
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-surefire-plugin</artifactId>
        <version>3.5.4</version>
        <configuration>
          <systemPropertyVariables>
            <java.util.logging.manager>org.jboss.logmanager.LogManager</java.util.logging.manager>
          </systemPropertyVariables>
        </configuration>
      </plugin>
      <plugin>
        <groupId>io.quarkus.platform</groupId>
        <artifactId>quarkus-maven-plugin</artifactId>
        <version>${quarkus.version}</version>
        <extensions>true</extensions>
        <executions>
          <execution>
            <goals>
              <goal>build</goal>
              <goal>generate-code</goal>
              <goal>generate-code-tests</goal>
            </goals>
          </execution>
        </executions>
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
    </plugins>
  </build>
</project>
```

`src/main/resources/application.properties`; the key comes from the environment variable
`OLIVIADB_API_KEY`:

<!-- test: guide-quarkus/src/main/resources/application.properties -->
```properties
oliviadb.url=http://127.0.0.1:8443
quarkus.banner.enabled=false
```

## 2. The model

An account, its postings, one rule, and your exceptions.

`Account.java`:

<!-- test: guide-quarkus/src/main/java/bank/Account.java -->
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

@Aggregate(notFound = AccountNotFound.class, alreadyExists = AccountExists.class)
@Condition(name = "funds", value = "after balance >= 0", raises = InsufficientFunds.class)
@Profile(
        name = "app",
        service = "dev",
        settings = {"consistency strong", "idempotency keep 1d", "txn scope cross"},
        grants = {
            "get Account/{id}/**",
            "insert Account",
            "update Account/{id}",
            "insert Account/{id}/Posting",
            "list Account/{id}/Posting limit 100",
            "watch Account/{id}/**"
        })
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

<!-- test: guide-quarkus/src/main/java/bank/Posting.java -->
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

<!-- test: guide-quarkus/src/main/java/bank/InsufficientFunds.java -->
```java
package bank;

import com.oliviadb.client.model.Refusal;

public class InsufficientFunds extends RuntimeException {
    public InsufficientFunds(Refusal refusal) {
        super("insufficient funds", refusal.cause());
    }
}
```

`AccountNotFound.java`:

<!-- test: guide-quarkus/src/main/java/bank/AccountNotFound.java -->
```java
package bank;

import com.oliviadb.client.model.Refusal;

public class AccountNotFound extends RuntimeException {
    public AccountNotFound(Refusal refusal) {
        super("no such account", refusal.cause());
    }
}
```

`AccountExists.java`:

<!-- test: guide-quarkus/src/main/java/bank/AccountExists.java -->
```java
package bank;

import com.oliviadb.client.model.Refusal;

public class AccountExists extends RuntimeException {
    public AccountExists(Refusal refusal) {
        super("the account exists already", refusal.cause());
    }
}
```

## 3. The client as a bean

`Database.java`:

<!-- test: guide-quarkus/src/main/java/bank/Database.java -->
```java
package bank;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.model.EntityDb;
import io.quarkus.arc.Arc;
import io.quarkus.vertx.http.runtime.CurrentVertxRequest;
import jakarta.enterprise.inject.Disposes;
import jakarta.enterprise.inject.Produces;
import jakarta.inject.Singleton;
import java.net.URI;
import java.nio.file.Path;
import java.time.Duration;
import java.util.Optional;
import org.eclipse.microprofile.config.inject.ConfigProperty;

/** One client and one {@code EntityDb} for the application. */
class Database {
    @Produces
    @Singleton
    OliviaDbClient client(
            @ConfigProperty(name = "oliviadb.url") URI url,
            @ConfigProperty(name = "oliviadb.api-key") String key,
            @ConfigProperty(name = "oliviadb.timeout-ms", defaultValue = "5000") long timeout,
            @ConfigProperty(name = "oliviadb.ca-file") Optional<String> caFile,
            CurrentVertxRequest request,
            Counters counters) {
        var builder = OliviaDbClient.builder(url)
                .apiKey(key)
                .timeout(Duration.ofMillis(timeout))
                .traceparent(() -> Arc.container().requestContext().isActive() && request.getCurrent() != null
                        ? request.getCurrent().request().getHeader("traceparent")
                        : null)
                .onRetry(retry -> counters.retried());
        caFile.ifPresent(file -> builder.caFile(Path.of(file)));
        return builder.build();
    }

    @Produces
    @Singleton
    EntityDb db(OliviaDbClient client) {
        return EntityDb.open(client, "bank", 1, Account.class, Posting.class);
    }

    void close(@Disposes OliviaDbClient client) {
        client.close();
    }
}
```

## 4. The service

A transaction is a lambda ([transactions](../java/transactions.md)). Under the request's key a repeated
request is done once, also after a restart.

`Bank.java`:

<!-- test: guide-quarkus/src/main/java/bank/Bank.java -->
```java
package bank;

import com.oliviadb.client.model.AlreadyCommittedException;
import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.model.Tx;
import com.oliviadb.client.model.TxnOptions;
import com.oliviadb.client.v2.Cursor;
import jakarta.enterprise.context.ApplicationScoped;
import java.math.BigDecimal;
import java.util.List;
import java.util.function.Consumer;

@ApplicationScoped
public class Bank {
    public record View(String number, String owner, BigDecimal balance) {}

    public record Postings(List<Posting> items, String next) {}

    private final EntityDb db;

    Bank(EntityDb db) {
        this.db = db;
    }

    void open(String number, String owner, BigDecimal balance) {
        db.insert(new Account(number, owner, balance));
    }

    View account(String number) {
        Account a = db.repository(Account.class).get(db.ref(Account.class, number));
        return new View(a.number, a.owner, a.balance);
    }

    void withdraw(String number, BigDecimal amount, String request) {
        once("withdraw:" + number + ":" + request, tx -> move(tx, number, amount.negate(), request));
    }

    /** Both accounts or neither. */
    void transfer(String from, String to, BigDecimal amount, String request) {
        once("transfer:" + from + ":" + request, tx -> {
            move(tx, from, amount.negate(), request);
            move(tx, to, amount, request);
        });
    }

    /** A transaction under the request's key: a repeated request is done once. */
    private void once(String key, Consumer<Tx> work) {
        try {
            db.runTxn(TxnOptions.key(key), tx -> {
                work.accept(tx);
            });
        } catch (AlreadyCommittedException done) {
            // the same request again: it was done
        }
    }

    private void move(Tx tx, String number, BigDecimal amount, String ref) {
        var account = db.ref(Account.class, number);
        tx.increment(account, Account_.BALANCE, amount);
        tx.require(account, Account_.FUNDS);
        tx.insertUnder(account, new Posting(ref, amount));
    }

    Postings postings(String number, String after, int limit) {
        var listing = db.repository(Posting.class)
                .list(db.ref(Account.class, number))
                .limit(Math.min(limit, 100));
        var page = (after == null ? listing : listing.after(new Cursor(after))).page();
        return new Postings(page.items(), page.cursor() == null ? null : page.cursor().text());
    }
}
```

## 5. The web layer

`BankResource.java`:

<!-- test: guide-quarkus/src/main/java/bank/BankResource.java -->
```java
package bank;

import jakarta.ws.rs.DefaultValue;
import jakarta.ws.rs.GET;
import jakarta.ws.rs.HeaderParam;
import jakarta.ws.rs.POST;
import jakarta.ws.rs.Path;
import jakarta.ws.rs.PathParam;
import jakarta.ws.rs.QueryParam;
import java.math.BigDecimal;
import org.jboss.resteasy.reactive.ResponseStatus;

@Path("/")
public class BankResource {
    public record NewAccount(String number, String owner, BigDecimal balance) {}

    public record Amount(BigDecimal amount) {}

    public record Transfer(String from, String to, BigDecimal amount) {}

    private final Bank bank;

    BankResource(Bank bank) {
        this.bank = bank;
    }

    @POST
    @Path("accounts")
    @ResponseStatus(201)
    public void open(NewAccount a) {
        bank.open(a.number(), a.owner(), positive(a.balance()));
    }

    @GET
    @Path("accounts/{number}")
    public Bank.View account(@PathParam("number") String number) {
        return bank.account(number);
    }

    @POST
    @Path("accounts/{number}/withdrawals")
    @ResponseStatus(201)
    public void withdraw(
            @PathParam("number") String number, @HeaderParam("Idempotency-Key") String key, Amount body) {
        bank.withdraw(number, positive(body.amount()), required(key));
    }

    @POST
    @Path("transfers")
    @ResponseStatus(201)
    public void transfer(@HeaderParam("Idempotency-Key") String key, Transfer t) {
        bank.transfer(t.from(), t.to(), positive(t.amount()), required(key));
    }

    @GET
    @Path("accounts/{number}/postings")
    public Bank.Postings postings(
            @PathParam("number") String number,
            @QueryParam("after") String after,
            @QueryParam("limit") @DefaultValue("20") int limit) {
        return bank.postings(number, after, limit);
    }

    private static BigDecimal positive(BigDecimal amount) {
        if (amount == null || amount.signum() < 0) {
            throw new IllegalArgumentException("not an amount");
        }
        return amount;
    }

    private static String required(String key) {
        if (key == null) {
            throw new IllegalArgumentException("Idempotency-Key is required");
        }
        return key;
    }
}
```

`Refusals.java`:

<!-- test: guide-quarkus/src/main/java/bank/Refusals.java -->
```java
package bank;

import com.oliviadb.client.OliviaDbException;
import com.oliviadb.client.OliviaDbException.UnavailableException;
import com.oliviadb.client.model.ConcurrentUpdateException;
import com.oliviadb.client.model.OutcomeUnknownException;
import jakarta.ws.rs.core.Response;
import org.jboss.resteasy.reactive.server.ServerExceptionMapper;

/** The refusals as HTTP responses, in one place. */
public class Refusals {
    @ServerExceptionMapper
    public Response notFound(AccountNotFound e) {
        return problem(404, e);
    }

    @ServerExceptionMapper({AccountExists.class, ConcurrentUpdateException.class})
    public Response conflict(RuntimeException e) {
        return problem(409, e);
    }

    @ServerExceptionMapper
    public Response funds(InsufficientFunds e) {
        return problem(422, e);
    }

    @ServerExceptionMapper
    public Response invalid(IllegalArgumentException e) {
        return problem(400, e);
    }

    @ServerExceptionMapper
    public Response rejected(OliviaDbException.InvalidRequestException e) {
        return problem(400, e);
    }

    @ServerExceptionMapper
    public Response unavailable(UnavailableException e) {
        return problem(503, e);
    }

    @ServerExceptionMapper
    public Response unknown(OutcomeUnknownException e) {
        return problem(504, e);
    }

    private static Response problem(int status, Exception e) {
        return Response.status(status)
                .type("application/problem+json")
                .entity(java.util.Map.of("status", status, "detail", e.getMessage()))
                .build();
    }
}
```

The calls block, so the methods run on worker threads. Do not call them from the event loop.

### Changes, metrics and traces

`Operations.java` streams the changes of an account ([the change stream](../java/beyond.md), which
needs the `watch` grant of the profile) and serves the counters. An open stream holds a worker thread.
The caller's W3C `traceparent` is sent on with each request to the database, so the server's spans
join your trace; the server has its own [metrics](../../observability.md). Keep `/metrics` away from
your users, and check who may read an account before you give out its changes.

`Counters.java`:

<!-- test: guide-quarkus/src/main/java/bank/Counters.java -->
```java
package bank;

import jakarta.inject.Singleton;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.LongAdder;
import java.util.stream.Collectors;
import org.jboss.resteasy.reactive.server.ServerResponseFilter;
import jakarta.ws.rs.container.ContainerResponseContext;

/** The responses by status and the requests to the database that were sent again. */
@Singleton
public class Counters {
    private final Map<Integer, LongAdder> answered = new ConcurrentHashMap<>();
    private final LongAdder sentAgain = new LongAdder();

    @ServerResponseFilter
    public void count(ContainerResponseContext response) {
        answered.computeIfAbsent(response.getStatus(), status -> new LongAdder()).increment();
    }

    void retried() {
        sentAgain.increment();
    }

    /** Prometheus text format. */
    String text() {
        return answered.entrySet().stream()
                        .map(e -> "bank_responses_total{status=\"" + e.getKey() + "\"} " + e.getValue() + "\n")
                        .collect(Collectors.joining())
                + "bank_database_retries_total " + sentAgain + "\n";
    }
}
```

`Operations.java`:

<!-- test: guide-quarkus/src/main/java/bank/Operations.java -->
```java
package bank;

import com.oliviadb.client.ChangeEvents;
import com.oliviadb.client.OliviaDbClient;
import jakarta.ws.rs.GET;
import jakarta.ws.rs.HeaderParam;
import jakarta.ws.rs.Path;
import jakarta.ws.rs.PathParam;
import jakarta.ws.rs.Produces;
import jakarta.ws.rs.core.Context;
import jakarta.ws.rs.core.MediaType;
import jakarta.ws.rs.sse.Sse;
import jakarta.ws.rs.sse.SseEventSink;
import java.io.IOException;
import java.util.List;

/** The counters and the changes of an account. */
@Path("/")
public class Operations {
    private final OliviaDbClient client;
    private final Counters counters;

    Operations(OliviaDbClient client, Counters counters) {
        this.client = client;
        this.counters = counters;
    }

    @GET
    @Path("metrics")
    @Produces(MediaType.TEXT_PLAIN)
    public String metrics() {
        return counters.text();
    }

    /** Server-sent events; the event id is the position to resume at, sent back as Last-Event-ID. */
    @GET
    @Path("accounts/{number}/events")
    @Produces(MediaType.SERVER_SENT_EVENTS)
    public void events(
            @PathParam("number") String number,
            @HeaderParam("Last-Event-ID") String from,
            @Context SseEventSink sink,
            @Context Sse sse)
            throws IOException {
        try (sink; ChangeEvents stream = client.changeStream(List.of("Account/" + number), from == null ? "now" : from)) {
            sink.send(sse.newEvent("following")).toCompletableFuture().join();
            while (!sink.isClosed() && stream.hasNext()) {
                var event = stream.next();
                var change = event.data();
                String text = change.get("op").asText() + " " + change.get("path").asText();
                sink.send(sse.newEventBuilder().id(event.id()).data(text).build())
                        .toCompletableFuture()
                        .join();
            }
        }
    }
}
```

| Property | Default | What it is |
|---|---|---|
| `oliviadb.url` | set in `application.properties` | the server |
| `oliviadb.api-key` | required: `OLIVIADB_API_KEY` | the key of the service |
| `oliviadb.ca-file` | the JDK's trust | the certificate authority of a private server certificate |
| `oliviadb.timeout-ms` | `5000` | how long one request to the database may take |

Every option of the client is on [connect and configure](../java/connect.md).

## 6. Run it

<!-- test: guide-quarkus/01-server.sh -->
```sh
mvn -B -q -Dquarkus.analytics.disabled=true compile oliviadb:schema
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-quarkus/02-run.sh -->
```sh
mvn -B -q -Dquarkus.analytics.disabled=true -Dmaven.test.skip=true package
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) java -Dquarkus.http.port=8972 -jar target/quarkus-app/quarkus-run.jar > app.log 2>&1 &
app=$!
trap 'kill $app' EXIT
until curl -s -o /dev/null http://127.0.0.1:8972/accounts/none; do kill -0 $app; sleep 0.5; done
curl -fsS -H 'content-type: application/json' -d '{"number":"A-1","owner":"Ann","balance":100.00}' http://127.0.0.1:8972/accounts
curl -fsS http://127.0.0.1:8972/accounts/A-1
echo
curl -sN -m 20 http://127.0.0.1:8972/accounts/A-1/events > events.log &
follow=$!
until grep -q following events.log 2>/dev/null; do sleep 0.2; done
curl -fsS -H 'content-type: application/json' -H 'Idempotency-Key: w-9' -d '{"amount":1.00}' http://127.0.0.1:8972/accounts/A-1/withdrawals
until [ "$(grep -c '^data:' events.log)" -ge 3 ]; do sleep 0.2; done
kill $follow
grep '^data:' events.log | sort
curl -fsS http://127.0.0.1:8972/metrics | grep -c '^bank_responses_total{status="201"}'
```

<!-- test: guide-quarkus/02-run.out -->
```text
{"number":"A-1","owner":"Ann","balance":100.00}
data:following
data:insert Account/A-1/Posting/w-9
data:replace Account/A-1
1
```

## 7. Test it

The test starts a server of its own:

`TestDatabase.java`:

<!-- test: guide-quarkus/src/test/java/bank/TestDatabase.java -->
```java
package bank;

import com.oliviadb.client.schema.SchemaEmitter;
import com.oliviadb.testcontainers.OliviaDbServer;
import io.quarkus.test.common.QuarkusTestResourceLifecycleManager;
import java.io.IOException;
import java.io.UncheckedIOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Map;

/** A server of the test's own, and the application's configuration pointed at it. */
public class TestDatabase implements QuarkusTestResourceLifecycleManager {
    private OliviaDbServer server;

    @Override
    public Map<String, String> start() {
        try {
            Path schema = Path.of("target/test-schema.olv");
            Files.createDirectories(schema.getParent());
            Files.writeString(schema, SchemaEmitter.emit("bank", 1, Account.class, Posting.class));
            server = OliviaDbServer.builder().schema(schema).principal("dev").start();
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
        return Map.of(
                "oliviadb.url", server.httpUri().toString(),
                "oliviadb.api-key", server.key(),
                "oliviadb.ca-file", server.caFile().toString());
    }

    @Override
    public void stop() {
        server.close();
    }
}
```

`BankTest.java`:

<!-- test: guide-quarkus/src/test/java/bank/BankTest.java -->
```java
package bank;

import static io.restassured.RestAssured.given;
import static io.restassured.RestAssured.when;
import static org.hamcrest.Matchers.contains;
import static org.hamcrest.Matchers.equalTo;

import io.quarkus.test.common.QuarkusTestResource;
import io.quarkus.test.junit.QuarkusTest;
import io.restassured.response.ValidatableResponse;
import org.junit.jupiter.api.Test;

@QuarkusTest
@QuarkusTestResource(TestDatabase.class)
class BankTest {
    @Test
    void theFlow() {
        String ann = "{\"number\":\"A-1\",\"owner\":\"Ann\",\"balance\":100.00}";
        post("/accounts", ann, null).statusCode(201);
        post("/accounts", ann, null).statusCode(409);
        post("/accounts", "{\"number\":\"B-1\",\"owner\":\"Bob\",\"balance\":0.00}", null).statusCode(201);
        when().get("/accounts/none").then().statusCode(404);

        for (int i = 0; i < 2; i++) { // the second call is the same request: done once
            post("/accounts/A-1/withdrawals", "{\"amount\":30.00}", "w-1").statusCode(201);
        }
        post("/accounts/A-1/withdrawals", "{\"amount\":500.00}", "w-2").statusCode(422);

        String transfer = "{\"from\":\"A-1\",\"to\":\"B-1\",\"amount\":50.00}";
        post("/transfers", transfer, "t-1").statusCode(201);
        post("/transfers", transfer, "t-2").statusCode(422); // 20.00 are left

        when().get("/accounts/A-1").then().body("balance", equalTo(20.0f));
        when().get("/accounts/B-1").then().body("balance", equalTo(50.0f));
        when().get("/accounts/A-1/postings").then().body("items.ref", contains("t-1", "w-1"));
        when().get("/accounts/A-1/postings?after=junk").then().statusCode(400);
    }

    private static ValidatableResponse post(String path, String body, String key) {
        var request = given().contentType("application/json").body(body);
        if (key != null) {
            request.header("Idempotency-Key", key);
        }
        return request.post(path).then();
    }
}
```

<!-- test: guide-quarkus/03-test.sh -->
```sh
OLIVIADB_SERVER_BIN=$(command -v oliviadb-server) mvn -B -q -Dquarkus.analytics.disabled=true test
```

## A later request: ETag and If-Match

A client reads in one request and writes in a later one. Send the version of what you showed as the
`ETag` of the `GET` (the node's `version` in double quotes), take it back from the `If-Match` header of
the write, and give it to the write:

```java
db.save(customer, Version.parse(ifMatch.replace("\"", "")));
```

Answer 412 to the concurrent update that follows when the node was written since, and 400 to a text
that is not a version. The rules, and a program that runs them:
[transactions](../java/transactions.md#if-version).

## Production

Deploy the schema of the classes first ([schema changes](../java/deploy.md)), set `oliviadb.url`, give
the key from your secret store, set `oliviadb.ca-file` for a private certificate authority and name
your service in the profile.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add OliviaDB to our Quarkus application as on the Quarkus page of
    the SDK 2.0 guides: annotated classes as the model, the client and EntityDb as producers, one use
    case in runTxn under the request's key, the refusals mapped with @ServerExceptionMapper, and a
    @QuarkusTest against OliviaDbServer. Run it and show me the output.
    ```
