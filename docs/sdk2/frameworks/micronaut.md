<!-- SPDX-License-Identifier: Apache-2.0 -->
# Micronaut

A Micronaut service with [your classes as the model](../java/model.md): a small bank with accounts
that belong to the caller, a withdrawal that is done once however often it is sent, a transfer in one
transaction, paged postings, a stream of changes and a test. No OliviaDB module for Micronaut is
needed: a factory gives the client and the `EntityDb` to the context.

The examples of this page were run with Micronaut 4.10.28 (the platform) and JDK 21; the code
compiles for Java 17. You need Maven and the `oliviadb` and `oliviadb-server` binaries on your `PATH`
([run the server](../../run.md)).

## 1. The build

<!-- test: guide-micronaut/pom.xml -->
```xml
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>bank</artifactId>
  <version>1.0</version>
  <properties>
    <maven.compiler.release>17</maven.compiler.release>
    <maven.compiler.parameters>true</maven.compiler.parameters>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
    <micronaut.version>4.10.28</micronaut.version>
    <oliviadb.version>0.7.1</oliviadb.version>
  </properties>
  <dependencyManagement>
    <dependencies>
      <dependency>
        <groupId>io.micronaut.platform</groupId>
        <artifactId>micronaut-platform</artifactId>
        <version>${micronaut.version}</version>
        <type>pom</type>
        <scope>import</scope>
      </dependency>
    </dependencies>
  </dependencyManagement>
  <dependencies>
    <dependency>
      <groupId>io.micronaut</groupId>
      <artifactId>micronaut-inject</artifactId>
    </dependency>
    <dependency>
      <groupId>io.micronaut</groupId>
      <artifactId>micronaut-http-server-netty</artifactId>
    </dependency>
    <dependency>
      <groupId>io.micronaut.serde</groupId>
      <artifactId>micronaut-serde-jackson</artifactId>
    </dependency>
    <dependency>
      <groupId>io.micronaut.validation</groupId>
      <artifactId>micronaut-validation</artifactId>
    </dependency>
    <dependency>
      <groupId>io.micronaut.security</groupId>
      <artifactId>micronaut-security</artifactId>
    </dependency>
    <dependency>
      <groupId>io.micronaut.micrometer</groupId>
      <artifactId>micronaut-micrometer-core</artifactId>
    </dependency>
    <dependency>
      <groupId>io.projectreactor</groupId>
      <artifactId>reactor-core</artifactId>
    </dependency>
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-client</artifactId>
      <version>${oliviadb.version}</version>
    </dependency>
    <dependency>
      <groupId>ch.qos.logback</groupId>
      <artifactId>logback-classic</artifactId>
      <scope>runtime</scope>
    </dependency>
    <dependency>
      <groupId>io.micronaut.test</groupId>
      <artifactId>micronaut-test-junit5</artifactId>
      <scope>test</scope>
    </dependency>
    <dependency>
      <groupId>org.junit.jupiter</groupId>
      <artifactId>junit-jupiter-engine</artifactId>
      <scope>test</scope>
    </dependency>
  </dependencies>
  <build>
    <plugins>
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-compiler-plugin</artifactId>
        <version>3.16.0</version>
        <configuration>
          <annotationProcessorPathsUseDepMgmt>true</annotationProcessorPathsUseDepMgmt>
          <annotationProcessorPaths>
            <path>
              <groupId>io.micronaut</groupId>
              <artifactId>micronaut-inject-java</artifactId>
            </path>
            <path>
              <groupId>io.micronaut.serde</groupId>
              <artifactId>micronaut-serde-processor</artifactId>
            </path>
            <path>
              <groupId>io.micronaut.validation</groupId>
              <artifactId>micronaut-validation-processor</artifactId>
            </path>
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
        <version>3.6.1</version>
      </plugin>
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-dependency-plugin</artifactId>
        <version>3.11.0</version>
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

## 2. The model

The same classes as on the [plain Java](java.md) page: an account, its postings, one rule and your
exceptions.

`Account.java`:

<!-- test: guide-micronaut/src/main/java/bank/Account.java -->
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

<!-- test: guide-micronaut/src/main/java/bank/Posting.java -->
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

<!-- test: guide-micronaut/src/main/java/bank/InsufficientFunds.java -->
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

<!-- test: guide-micronaut/src/main/java/bank/AccountNotFound.java -->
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

<!-- test: guide-micronaut/src/main/java/bank/AccountExists.java -->
```java
package bank;

import com.oliviadb.client.model.Refusal;

public class AccountExists extends RuntimeException {
    public AccountExists(Refusal refusal) {
        super("the account exists already", refusal.cause());
    }
}
```

`NotYours.java`, the refusal of the service itself:

<!-- test: guide-micronaut/src/main/java/bank/NotYours.java -->
```java
package bank;

/** The account is another user's. */
public class NotYours extends RuntimeException {}
```

## 3. Configuration

<!-- test: guide-micronaut/src/main/resources/application.properties -->
```properties
micronaut.server.port=${PORT:3000}
micronaut.server.host=127.0.0.1
micronaut.server.max-request-size=4KB
micronaut.executors.blocking.type=fixed
micronaut.executors.blocking.n-threads=16
oliviadb.url=${OLIVIADB_URL:`http://127.0.0.1:8443`}
oliviadb.api-key=${OLIVIADB_API_KEY}
oliviadb.timeout=${OLIVIADB_TIMEOUT:5s}
```

<!-- test: guide-micronaut/src/main/resources/logback.xml -->
```xml
<configuration>
  <appender name="out" class="ch.qos.logback.core.ConsoleAppender">
    <encoder><pattern>%level %logger{0}: %msg%n</pattern></encoder>
  </appender>
  <root level="warn"><appender-ref ref="out"/></root>
</configuration>
```

| Variable | Default | What it is |
|---|---|---|
| `OLIVIADB_URL` | `http://127.0.0.1:8443` | the server |
| `OLIVIADB_API_KEY` | required | the key of the service |
| `OLIVIADB_CA_FILE` | the JDK's trust | the certificate authority of a private server certificate (the property `oliviadb.ca-file`) |
| `OLIVIADB_TIMEOUT` | `5s` | how long one request to the database may take |
| `APP_TOKENS` | required | `token=user,...`: the users of this application (the property `app.tokens`) |
| `PORT` | `3000` | where the service listens, on 127.0.0.1 |

Every option of the client is on [connect and configure](../java/connect.md).

## 4. The client as a bean

One client and one `EntityDb` for the context: both are safe to share between threads.
`EntityDb.open` checks the schema, and `preDestroy` closes the client when the context stops.

`Database.java`:

<!-- test: guide-micronaut/src/main/java/bank/Database.java -->
```java
package bank;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.model.EntityDb;
import io.micrometer.core.instrument.MeterRegistry;
import io.micronaut.context.annotation.Bean;
import io.micronaut.context.annotation.Factory;
import io.micronaut.context.annotation.Property;
import io.micronaut.http.context.ServerRequestContext;
import jakarta.annotation.Nullable;
import jakarta.inject.Singleton;
import java.net.URI;
import java.nio.file.Path;
import java.time.Duration;

/** One client and one {@code EntityDb} for the application, closed when the context stops. */
@Factory
class Database {
    @Singleton
    @Bean(preDestroy = "close")
    OliviaDbClient client(
            @Property(name = "oliviadb.url") URI url,
            @Property(name = "oliviadb.api-key") String key,
            @Property(name = "oliviadb.timeout") Duration timeout,
            @Nullable @Property(name = "oliviadb.ca-file") String caFile,
            MeterRegistry meters) {
        var builder = OliviaDbClient.builder(url)
                .apiKey(key)
                .timeout(timeout)
                .traceparent(() -> ServerRequestContext.currentRequest()
                        .map(request -> request.getHeaders().get("traceparent"))
                        .orElse(null))
                .onRetry(retry -> meters.counter("bank.database.retries").increment());
        if (caFile != null) {
            builder.caFile(Path.of(caFile));
        }
        return builder.build();
    }

    @Singleton
    EntityDb db(OliviaDbClient client) {
        return EntityDb.open(client, "bank", 1, Account.class, Posting.class);
    }
}
```

## 5. The service

A transaction is a lambda ([transactions](../java/transactions.md)). Under the request's key a
repeated request is done once. An account of another user reads as absent.

`Bank.java`:

<!-- test: guide-micronaut/src/main/java/bank/Bank.java -->
```java
package bank;

import com.oliviadb.client.model.AlreadyCommittedException;
import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.model.Tx;
import com.oliviadb.client.model.TxnOptions;
import com.oliviadb.client.v2.Cursor;
import jakarta.inject.Singleton;
import java.math.BigDecimal;
import java.util.List;
import java.util.function.Consumer;

@Singleton
public class Bank {
    public record View(String number, String owner, BigDecimal balance) {}

    public record Postings(List<Posting> items, String next) {}

    private final EntityDb db;

    Bank(EntityDb db) {
        this.db = db;
    }

    /** The account, when it is the caller's: another owner's account reads as absent. */
    Account own(String principal, String number) {
        Account a = db.repository(Account.class).get(db.ref(Account.class, number));
        if (!a.owner.equals(principal)) {
            throw new NotYours();
        }
        return a;
    }

    void open(String number, String owner, BigDecimal balance) {
        db.insert(new Account(number, owner, balance));
    }

    View account(String principal, String number) {
        Account a = own(principal, number);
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

## 6. Who calls

Micronaut Security reads the bearer token; this bean says whose it is. It stands in for your identity
provider.

`Tokens.java`:

<!-- test: guide-micronaut/src/main/java/bank/Tokens.java -->
```java
package bank;

import io.micronaut.context.annotation.Property;
import io.micronaut.core.async.publisher.Publishers;
import io.micronaut.http.HttpRequest;
import io.micronaut.security.authentication.Authentication;
import io.micronaut.security.token.validator.TokenValidator;
import jakarta.inject.Singleton;
import java.util.HashMap;
import java.util.Map;
import org.reactivestreams.Publisher;

/** The application's own users: bearer token to user name, from {@code APP_TOKENS}. */
@Singleton
class Tokens implements TokenValidator<HttpRequest<?>> {
    private final Map<String, String> users = new HashMap<>();

    Tokens(@Property(name = "app.tokens") String tokens) {
        for (var pair : tokens.split(",")) {
            var kv = pair.split("=", 2);
            users.put(kv[0], kv[1]);
        }
    }

    @Override
    public Publisher<Authentication> validateToken(String token, HttpRequest<?> request) {
        String user = users.get(token);
        return user == null ? Publishers.empty() : Publishers.just(Authentication.build(user));
    }
}
```

## 7. The web layer

Validation is on the request records and the parameters; what does not pass is a 400 before the
service is called.

`BankController.java`:

<!-- test: guide-micronaut/src/main/java/bank/BankController.java -->
```java
package bank;

import com.oliviadb.client.ChangeEvents;
import com.oliviadb.client.OliviaDbClient;
import io.micronaut.core.annotation.Nullable;
import io.micronaut.http.HttpStatus;
import io.micronaut.http.MediaType;
import io.micronaut.http.annotation.Body;
import io.micronaut.http.annotation.Controller;
import io.micronaut.http.annotation.Get;
import io.micronaut.http.annotation.Header;
import io.micronaut.http.annotation.PathVariable;
import io.micronaut.http.annotation.Post;
import io.micronaut.http.annotation.QueryValue;
import io.micronaut.http.annotation.Status;
import io.micronaut.http.sse.Event;
import io.micronaut.scheduling.TaskExecutors;
import io.micronaut.scheduling.annotation.ExecuteOn;
import io.micronaut.security.annotation.Secured;
import io.micronaut.security.rules.SecurityRule;
import io.micronaut.serde.annotation.Serdeable;
import jakarta.validation.Valid;
import jakarta.validation.constraints.DecimalMin;
import jakarta.validation.constraints.Digits;
import jakarta.validation.constraints.Max;
import jakarta.validation.constraints.Min;
import jakarta.validation.constraints.NotNull;
import jakarta.validation.constraints.Pattern;
import java.math.BigDecimal;
import java.security.Principal;
import java.util.List;
import org.reactivestreams.Publisher;
import reactor.core.publisher.Flux;
import reactor.core.scheduler.Schedulers;

/** The routes. Every method needs a user; the calls block, so they run on the blocking executor. */
@Controller("/")
@Secured(SecurityRule.IS_AUTHENTICATED)
@ExecuteOn(TaskExecutors.BLOCKING)
class BankController {
    static final String NUMBER = "[A-Za-z0-9-]{1,12}";
    static final String KEY = "[A-Za-z0-9-]{1,36}";

    @Serdeable
    record NewAccount(
            @NotNull @Pattern(regexp = NUMBER) String number,
            @NotNull @DecimalMin("0") @Digits(integer = 10, fraction = 2) BigDecimal balance) {}

    @Serdeable
    record Amount(@NotNull @DecimalMin("0") @Digits(integer = 10, fraction = 2) BigDecimal amount) {}

    @Serdeable
    record Transfer(
            @NotNull @Pattern(regexp = NUMBER) String from,
            @NotNull @Pattern(regexp = NUMBER) String to,
            @NotNull @DecimalMin("0") @Digits(integer = 10, fraction = 2) BigDecimal amount) {}

    @Serdeable
    record View(String number, String owner, BigDecimal balance) {}

    @Serdeable
    record Item(String ref, BigDecimal amount) {}

    @Serdeable
    record Page(List<Item> items, @Nullable String next) {}

    private final Bank bank;
    private final OliviaDbClient client;

    BankController(Bank bank, OliviaDbClient client) {
        this.bank = bank;
        this.client = client;
    }

    @Post("accounts")
    @Status(HttpStatus.CREATED)
    void open(Principal user, @Body @Valid NewAccount a) {
        bank.open(a.number(), user.getName(), a.balance());
    }

    @Get("accounts/{number}")
    View account(Principal user, @PathVariable String number) {
        var a = bank.account(user.getName(), number);
        return new View(a.number(), a.owner(), a.balance());
    }

    @Post("accounts/{number}/withdrawals")
    @Status(HttpStatus.CREATED)
    void withdraw(
            Principal user,
            @PathVariable String number,
            @Header("Idempotency-Key") @Pattern(regexp = KEY) String key,
            @Body @Valid Amount body) {
        bank.own(user.getName(), number);
        bank.withdraw(number, body.amount(), key);
    }

    @Post("transfers")
    @Status(HttpStatus.CREATED)
    void transfer(
            Principal user, @Header("Idempotency-Key") @Pattern(regexp = KEY) String key, @Body @Valid Transfer t) {
        bank.own(user.getName(), t.from());
        bank.transfer(t.from(), t.to(), t.amount(), key);
    }

    @Get("accounts/{number}/postings")
    Page postings(
            Principal user,
            @PathVariable String number,
            @Nullable @QueryValue String after,
            @QueryValue(defaultValue = "20") @Min(1) @Max(100) int limit) {
        bank.own(user.getName(), number);
        var page = bank.postings(number, after, limit);
        return new Page(page.items().stream().map(p -> new Item(p.ref(), p.amount())).toList(), page.next());
    }

    /** The changes of one account as server-sent events; the event id is the position to resume at. */
    @Get(value = "accounts/{number}/events", produces = MediaType.TEXT_EVENT_STREAM)
    Publisher<Event<String>> events(
            Principal user, @PathVariable String number, @Nullable @Header("Last-Event-ID") String from) {
        bank.own(user.getName(), number);
        ChangeEvents stream = client.changeStream(List.of("Account/" + number), from == null ? "now" : from);
        return Flux.<Event<String>>create(sink -> {
                    sink.onDispose(stream::close);
                    sink.next(Event.of("following"));
                    while (!sink.isCancelled() && stream.hasNext()) {
                        var event = stream.next();
                        var change = event.data();
                        sink.next(Event.of(change.get("op").asText() + " " + change.get("path").asText())
                                .id(event.id()));
                    }
                    sink.complete();
                })
                .subscribeOn(Schedulers.boundedElastic());
    }
}
```

`Refusals.java`:

<!-- test: guide-micronaut/src/main/java/bank/Refusals.java -->
```java
package bank;

import com.oliviadb.client.OliviaDbException;
import com.oliviadb.client.OliviaDbException.UnavailableException;
import com.oliviadb.client.model.ConcurrentUpdateException;
import com.oliviadb.client.model.InvalidCursorException;
import com.oliviadb.client.model.OutcomeUnknownException;
import io.micronaut.http.HttpRequest;
import io.micronaut.http.HttpResponse;
import io.micronaut.http.HttpStatus;
import io.micronaut.http.annotation.Controller;
import io.micronaut.http.annotation.Error;
import io.micronaut.serde.annotation.Serdeable;

/** The refusals as HTTP responses, in one place. */
@Controller("/refusals")
class Refusals {
    @Serdeable
    record Problem(int status, String detail) {}

    @Error(global = true, exception = AccountNotFound.class)
    HttpResponse<?> notFound(HttpRequest<?> request) {
        return problem(HttpStatus.NOT_FOUND, "no such account");
    }

    @Error(global = true, exception = NotYours.class)
    HttpResponse<?> notYours(HttpRequest<?> request) {
        return problem(HttpStatus.NOT_FOUND, "no such account");
    }

    @Error(global = true)
    HttpResponse<?> exists(HttpRequest<?> request, AccountExists e) {
        return problem(HttpStatus.CONFLICT, e.getMessage());
    }

    @Error(global = true)
    HttpResponse<?> changed(HttpRequest<?> request, ConcurrentUpdateException e) {
        return problem(HttpStatus.CONFLICT, e.getMessage());
    }

    @Error(global = true)
    HttpResponse<?> rejected(HttpRequest<?> request, OliviaDbException.InvalidRequestException e) {
        return problem(HttpStatus.BAD_REQUEST, e.getMessage());
    }

    @Error(global = true)
    HttpResponse<?> funds(HttpRequest<?> request, InsufficientFunds e) {
        return problem(HttpStatus.UNPROCESSABLE_ENTITY, e.getMessage());
    }

    @Error(global = true)
    HttpResponse<?> badCursor(HttpRequest<?> request, InvalidCursorException e) {
        return problem(HttpStatus.BAD_REQUEST, e.getMessage());
    }

    @Error(global = true)
    HttpResponse<?> unavailable(HttpRequest<?> request, UnavailableException e) {
        return problem(HttpStatus.SERVICE_UNAVAILABLE, "the database is not reachable");
    }

    @Error(global = true)
    HttpResponse<?> unknown(HttpRequest<?> request, OutcomeUnknownException e) {
        return problem(HttpStatus.GATEWAY_TIMEOUT, "not known whether it was done: send it again with the same key");
    }

    private static HttpResponse<?> problem(HttpStatus status, String detail) {
        return HttpResponse.status(status)
                .contentType("application/problem+json")
                .body(new Problem(status.getCode(), detail));
    }
}
```

`Operations.java`:

<!-- test: guide-micronaut/src/main/java/bank/Operations.java -->
```java
package bank;

import com.oliviadb.client.OliviaDbClient;
import io.micrometer.core.instrument.MeterRegistry;
import io.micronaut.http.MediaType;
import io.micronaut.http.annotation.Controller;
import io.micronaut.http.annotation.Get;
import io.micronaut.scheduling.TaskExecutors;
import io.micronaut.scheduling.annotation.ExecuteOn;
import io.micronaut.security.annotation.Secured;
import io.micronaut.security.rules.SecurityRule;
import java.util.Map;

/** For the platform, not for users: the readiness probe and the counters. */
@Controller
@Secured(SecurityRule.IS_ANONYMOUS)
@ExecuteOn(TaskExecutors.BLOCKING)
class Operations {
    private final OliviaDbClient client;
    private final MeterRegistry meters;

    Operations(OliviaDbClient client, MeterRegistry meters) {
        this.client = client;
        this.meters = meters;
    }

    @Get("healthz")
    Map<String, String> health() {
        client.request("GET", "/readyz", null);
        return Map.of("status", "ok");
    }

    @Get(value = "metrics", produces = MediaType.TEXT_PLAIN)
    String metrics() {
        var text = new StringBuilder();
        for (var meter : meters.getMeters()) {
            if (meter.getId().getName().startsWith("bank.")) {
                var status = meter.getId().getTag("status");
                var name = meter.getId().getName() + (status == null ? "" : "{status=" + status + "}");
                meter.measure().forEach(m -> text.append(name + " " + (long) m.getValue() + "\n"));
            }
        }
        return text.toString();
    }
}
```

`Counting.java`:

<!-- test: guide-micronaut/src/main/java/bank/Counting.java -->
```java
package bank;

import io.micrometer.core.instrument.MeterRegistry;
import io.micronaut.context.event.ShutdownEvent;
import io.micronaut.http.MutableHttpResponse;
import io.micronaut.http.annotation.ResponseFilter;
import io.micronaut.http.annotation.ServerFilter;
import io.micronaut.runtime.event.annotation.EventListener;

/** Counts the responses by status, and says when the application has stopped. */
@ServerFilter("/**")
class Counting {
    private final MeterRegistry meters;

    Counting(MeterRegistry meters) {
        this.meters = meters;
    }

    @ResponseFilter
    void count(MutableHttpResponse<?> response) {
        meters.counter("bank.responses", "status", String.valueOf(response.code())).increment();
    }

    @EventListener
    void stopped(ShutdownEvent event) {
        System.out.println("stopped");
    }
}
```

`App.java`:

<!-- test: guide-micronaut/src/main/java/bank/App.java -->
```java
package bank;

import io.micronaut.runtime.Micronaut;

public final class App {
    public static void main(String[] args) {
        Micronaut.run(App.class, args);
    }
}
```

## 8. Run it and try it

<!-- test: guide-micronaut/01-server.sh -->
```sh
mvn -B -q compile oliviadb:schema
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-micronaut/02-run.sh -->
```sh
mvn -B -q -Dmaven.test.skip=true package dependency:copy-dependencies -DincludeScope=runtime
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) APP_TOKENS=ann-token=ann,bob-token=bob PORT=8976
java -cp 'target/classes:target/dependency/*' bank.App > app.log 2>&1 &
app=$!
trap 'kill $app 2>/dev/null || true' EXIT
base=http://127.0.0.1:8976
until curl -fs -o /dev/null $base/healthz; do kill -0 $app; sleep 0.3; done

# send TOKEN PATH BODY KEY: prints the status
send() { curl -s -o /dev/null -w '%{http_code}\n' -H "Authorization: Bearer $1" -H "Idempotency-Key: $4" -H 'Content-Type: application/json' -d "$3" $base$2; }
send ann-token /accounts '{"number":"A-1","balance":100.00}' -
send ann-token /accounts '{"number":"A-1","balance":100.00}' -
send bob-token /accounts '{"number":"B-1","balance":0}' -

curl -sN -m 20 -H 'Authorization: Bearer ann-token' $base/accounts/A-1/events > events.log &
follow=$!
until grep -q following events.log 2>/dev/null; do sleep 0.2; done

send ann-token /accounts/A-1/withdrawals '{"amount":30.00}' w-1
send ann-token /accounts/A-1/withdrawals '{"amount":30.00}' w-1
send ann-token /accounts/A-1/withdrawals '{"amount":500}' w-2
send ann-token /accounts/A-1/withdrawals '{"amount":1.005}' w-3
send bob-token /accounts/A-1/withdrawals '{"amount":1}' w-4
send nobody /accounts/A-1/withdrawals '{"amount":1}' w-5
send ann-token /transfers '{"from":"A-1","to":"B-1","amount":50.00}' t-1
curl -s -H 'Authorization: Bearer ann-token' $base/accounts/A-1; echo
curl -s -H 'Authorization: Bearer ann-token' "$base/accounts/A-1/postings?limit=1" | grep -o '"items":\[[^]]*\]'
curl -s -o /dev/null -w '%{http_code}\n' -H 'Authorization: Bearer ann-token' "$base/accounts/A-1/postings?after=junk"
curl -s -H 'Authorization: Bearer bob-token' $base/accounts/A-1; echo

until [ "$(grep -c '^data:' events.log)" -ge 5 ]; do sleep 0.2; done
kill $follow
grep '^data:' events.log | sort | uniq -c | sed 's/^ *//'
curl -s $base/metrics | grep 'status=201'
kill $app
wait $app || true
tail -1 app.log
```

<!-- test: guide-micronaut/02-run.out -->
```text
201
409
201
201
201
422
400
404
401
201
{"number":"A-1","owner":"ann","balance":20.00}
"items":[{"ref":"t-1","amount":-50.00}]
400
{"status":404,"detail":"no such account"}
1 data: following
1 data: insert Account/A-1/Posting/t-1
1 data: insert Account/A-1/Posting/w-1
2 data: replace Account/A-1
bank.responses{status=201} 5
stopped
```

The second `w-1` is the same request: it was done once. An event arrives for each node a committed
transaction changed; the first one, `following`, is the service's own. The last line is printed
after a stop signal.

## 9. Test it

The test starts the context and calls the service against the development server that is running.

<!-- test: guide-micronaut/src/test/java/bank/BankTest.java -->
```java
package bank;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;

import io.micronaut.context.annotation.Property;
import io.micronaut.test.extensions.junit5.annotation.MicronautTest;
import jakarta.inject.Inject;
import java.math.BigDecimal;
import org.junit.jupiter.api.Test;

@MicronautTest
@Property(name = "app.tokens", value = "t=ann")
@Property(name = "micronaut.server.port", value = "-1")
class BankTest {
    @Inject
    Bank bank;

    @Test
    void aWithdrawalIsDoneOnceAndNeverOverdraws() {
        String number = "T-" + System.nanoTime() % 1_000_000;
        bank.open(number, "ann", new BigDecimal("10.00"));

        bank.withdraw(number, new BigDecimal("4.00"), "w-1");
        bank.withdraw(number, new BigDecimal("4.00"), "w-1");
        assertThrows(InsufficientFunds.class, () -> bank.withdraw(number, new BigDecimal("7.00"), "w-2"));
        assertThrows(NotYours.class, () -> bank.account("bob", number));

        assertEquals(0, new BigDecimal("6.00").compareTo(bank.account("ann", number).balance()));
    }
}
```

<!-- test: guide-micronaut/03-test.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q test > test.log 2>&1 || { cat test.log; exit 1; }
grep -h 'Tests run' target/surefire-reports/*.txt | sed 's/, Time.*//' 
```

<!-- test: guide-micronaut/03-test.out -->
```text
Tests run: 1, Failures: 0, Errors: 0, Skipped: 0
```

## Metrics, traces, deployment

* Counters of the application go to Micrometer's registry; add the registry module of your
  monitoring system and its endpoint. The server has its own [metrics](../../observability.md).
* The `traceparent` header of the request is sent on with each request to the database, so the
  server's spans join the caller's trace. The client opens no span of its own for `EntityDb` calls.
* Deploy the schema before the program ([schema changes](../java/deploy.md)), give the key and the
  tokens from your secret store, and use `/healthz` as the readiness probe.
  `mvn package dependency:copy-dependencies -DincludeScope=runtime` leaves what section 8 runs.

## Limits

All requests reach the database under the service's key: the Java client has no per-request
[on behalf of](../../network-api.md#on-behalf-of-an-end-user), so what a user may see is decided in
`Bank`. An open event stream holds a thread.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add OliviaDB to our Micronaut service as on the Micronaut page
    of the SDK 2.0 guides: a factory for one client and one EntityDb closed on shutdown, the use cases
    in a singleton, validation on the request records, the refusals mapped in one place and a test.
    Run it and show me the output.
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
