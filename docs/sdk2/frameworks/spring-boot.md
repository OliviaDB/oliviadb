---
title: Spring Boot with your own classes
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Spring Boot

A Spring Boot application with your classes as the model: the starter makes the `EntityDb` bean and
binds it to `@Transactional`. This page builds a small bank: accounts, a withdrawal that is done once
however often it is sent, a transfer in one transaction, paged postings and a test.

The starter, its typed template, Spring Data repositories for typed aggregates and the DL/I support
are on [Spring Boot and Spring Data](../../spring.md). Java 17 or later, Maven, and the `oliviadb`
and `oliviadb-server` binaries on your `PATH`
([run the server](../../run.md): release archive, Homebrew or source build).

## 1. The build

<!-- test: guide-spring-boot/pom.xml -->
```xml
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <parent>
    <groupId>org.springframework.boot</groupId>
    <artifactId>spring-boot-starter-parent</artifactId>
    <version>4.2.0</version>
  </parent>
  <groupId>com.example</groupId>
  <artifactId>bank</artifactId>
  <version>1.0</version>
  <properties>
    <java.version>17</java.version>
    <oliviadb.version>0.7.1</oliviadb.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>org.springframework.boot</groupId>
      <artifactId>spring-boot-starter-web</artifactId>
    </dependency>
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-spring-boot-starter</artifactId>
      <version>${oliviadb.version}</version>
    </dependency>
    <dependency>
      <groupId>org.springframework.boot</groupId>
      <artifactId>spring-boot-starter-test</artifactId>
      <scope>test</scope>
    </dependency>
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-testcontainers</artifactId>
      <version>${oliviadb.version}</version>
      <scope>test</scope>
    </dependency>
  </dependencies>
  <build>
    <plugins>
      <!-- From JDK 23 the annotation processor that writes Account_ must be named. -->
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-compiler-plugin</artifactId>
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
        <groupId>org.springframework.boot</groupId>
        <artifactId>spring-boot-maven-plugin</artifactId>
      </plugin>
      <!-- For a native image (mvn -Pnative native:compile); idle without that profile. -->
      <plugin>
        <groupId>org.graalvm.buildtools</groupId>
        <artifactId>native-maven-plugin</artifactId>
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

`src/main/resources/application.properties`:

<!-- test: guide-spring-boot/src/main/resources/application.properties -->
```properties
oliviadb.client.url=${OLIVIADB_URL:http://127.0.0.1:8443}
oliviadb.client.api-key=${OLIVIADB_API_KEY}
# The classes are the model: this schema's name and version.
oliviadb.model.schema=bank
oliviadb.model.version=1
spring.main.banner-mode=off
```

`oliviadb.model.schema` turns the model on. The `EntityDb` bean takes the application's `@Aggregate`,
`@Child` and `@Projection` classes; `oliviadb.model.packages` names other packages. Add
`oliviadb.client.ca-file` for a private certificate authority. Without `oliviadb.model.schema` there
is no `EntityDb` bean.

## 2. The model

The classes of [the model](../java/model.md): an account, its postings, one rule, and your
exceptions. It also has an index, two audit fields and a value type, which the later sections use.

`Account.java`:

<!-- test: guide-spring-boot/src/main/java/bank/Account.java -->
```java
package bank;

import com.oliviadb.client.model.Children;
import com.oliviadb.client.schema.Aggregate;
import com.oliviadb.client.schema.ChildCollection;
import com.oliviadb.client.schema.Condition;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Index;
import com.oliviadb.client.schema.Key;
import com.oliviadb.client.schema.Profile;
import java.math.BigDecimal;
import java.time.Instant;

@Aggregate(notFound = AccountNotFound.class, alreadyExists = AccountExists.class)
@Condition(name = "funds", value = "after balance >= 0", raises = InsufficientFunds.class)
@Index(name = "account_by_owner", fields = "owner")
@Profile(
        name = "app",
        service = "dev",
        settings = {"consistency strong", "idempotency keep 1d", "txn scope cross"},
        grants = {
            "get Account/{id}/**",
            "insert Account",
            "update Account/{id}",
            "list Account limit 100",
            "lookup account_by_owner -> Account",
            "insert Account/{id}/Posting",
            "list Account/{id}/Posting limit 100"
        })
public class Account {
    @Key(type = "string(12)")
    String number;

    @Field(number = 1, type = "string(80)")
    String owner;

    @Field(number = 2, type = "decimal(12,2)")
    BigDecimal balance;

    @Field(number = 3, type = "string(3)")
    CurrencyCode currency;

    @Field(number = 4)
    Instant openedAt;

    @Field(number = 5, type = "string(80)")
    String openedBy;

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

`CurrencyCode.java`, a value type: a record with one component is stored as that component.

<!-- test: guide-spring-boot/src/main/java/bank/CurrencyCode.java -->
```java
package bank;

import java.util.Currency;

public record CurrencyCode(String code) {
    public CurrencyCode {
        Currency.getInstance(code); // refuses what is not an ISO 4217 code, also when read
    }

    Currency toCurrency() {
        return Currency.getInstance(code);
    }
}
```

`Posting.java`:

<!-- test: guide-spring-boot/src/main/java/bank/Posting.java -->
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

<!-- test: guide-spring-boot/src/main/java/bank/InsufficientFunds.java -->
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

<!-- test: guide-spring-boot/src/main/java/bank/AccountNotFound.java -->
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

<!-- test: guide-spring-boot/src/main/java/bank/AccountExists.java -->
```java
package bank;

import com.oliviadb.client.model.Refusal;

public class AccountExists extends RuntimeException {
    public AccountExists(Refusal refusal) {
        super("the account exists already", refusal.cause());
    }
}
```

## 3. Repository and service

`Accounts.java`:

<!-- test: guide-spring-boot/src/main/java/bank/Accounts.java -->
```java
package bank;

import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.model.Repository;
import java.math.BigDecimal;
import java.util.List;
import org.springframework.stereotype.Component;

/** A repository is a bean of yours. Annotate it {@code @Component}, not {@code @Repository}. */
@Component
class Accounts extends Repository<Account> {
    Accounts(EntityDb db) {
        super(db, Account.class);
    }

    /** Where Spring Data derives {@code findByOwner} from its name: a method over the index. */
    List<Account> ownedBy(String owner) {
        try (var found = listBy(Account_.OWNER, owner).stream()) {
            return found.toList();
        }
    }

    /** A query on a field with no index: a condition on a listing, which the server filters. */
    List<Account> below(BigDecimal balance) {
        try (var found = list().where(Account_.BALANCE.lt(balance)).stream()) {
            return found.toList();
        }
    }
}
```

`Bank.java`:

<!-- test: guide-spring-boot/src/main/java/bank/Bank.java -->
```java
package bank;

import com.oliviadb.client.model.AlreadyCommittedException;
import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.model.Tx;
import com.oliviadb.client.model.TxnOptions;
import com.oliviadb.client.v2.Cursor;
import java.math.BigDecimal;
import java.time.Instant;
import java.time.temporal.ChronoUnit;
import java.util.List;
import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

@Service
class Bank {
    record View(String number, String owner, BigDecimal balance) {}

    record Postings(List<Posting> items, String next) {}

    private final EntityDb db;
    private final Accounts accounts;

    Bank(EntityDb db, Accounts accounts) {
        this.db = db;
        this.accounts = accounts;
    }

    void open(String number, String owner, BigDecimal balance) {
        Account account = new Account(number, owner, balance);
        account.currency = new CurrencyCode("EUR");
        account.openedAt = Instant.now().truncatedTo(ChronoUnit.MILLIS);
        account.openedBy = "bank"; // the signed-in user, from your security context
        db.insert(account);
    }

    View account(String number) {
        Account a = accounts.get(db.ref(Account.class, number));
        return new View(a.number, a.owner, a.balance);
    }

    /** One transaction of its own, under the request's key: a repeated request is done once. */
    void withdraw(String number, BigDecimal amount, String request) {
        try {
            db.runTxn(TxnOptions.key("withdraw:" + number + ":" + request), tx -> {
                move(tx, number, amount.negate(), request);
            });
        } catch (AlreadyCommittedException done) {
            // the same request again: it was done
        }
    }

    /** Both accounts or neither: Spring begins the transaction and commits it on return. */
    @Transactional
    public void transfer(String from, String to, BigDecimal amount, String request) {
        Tx tx = db.current().orElseThrow();
        move(tx, from, amount.negate(), request);
        move(tx, to, amount, request);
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

## Transactions

`withdraw` runs one transaction itself, under the request's key. `transfer` is declarative:

| Under `@Transactional` | |
|---|---|
| writes | queued and sent at commit, all or none |
| reads through repositories | the transaction's reads: the commit depends on them |
| read after a write | refused |
| attempts | one; a node that changed under the method is `ConcurrentUpdateException`, and the method is not run again |
| a runtime exception of the method | rolls back: nothing is sent (checked exceptions follow Spring's `rollbackFor`) |
| no answer to the commit | `OutcomeUnknownException`: read before you try again |
| `findBy`, `listBy`, `list()` of roots | refused; use `db.current().orElseThrow().findByUnguarded(..)` |
| objects read before the method | cannot be saved in it: read them inside |
| reactive transactions | refused |

Use `runTxn(TxnOptions.key(..), ..)` where a request must be done once, or must be run again when
data changed. Where the context also has the typed client's or the DL/I transaction manager, the
model's is the default; `oliviadb.client.primary-transaction-manager=model|aggregate|dli` chooses.

## Transaction propagation

| Propagation | With the model's transaction manager |
|---|---|
| `REQUIRED`, the default | joins the running transaction, or begins one |
| `SUPPORTS`, `MANDATORY` | join the running one; without one, no transaction, or an exception |
| `REQUIRES_NEW` | sets the running one aside and commits on its own |
| `NOT_SUPPORTED` | sets the running one aside: each call is a request of its own |
| `NEVER` | refused inside a transaction |
| `NESTED` | begins one where none runs; inside one it is refused, as there are no savepoints |

`readOnly`, `isolation` and `timeout` have no effect on the model: a read-only method can still write,
every commit depends on what the method read, and the client's request timeout bounds a call.

A `REQUIRES_NEW` transaction is committed when it returns, so it stays when the outer one rolls back:
the place for an entry in a journal of attempts.

## Queries, custom methods and paging

A repository is your class, so a query is a method of it: nothing is derived from a method's name.

| In Spring Data JPA | Here |
|---|---|
| `findById` | `find(db.ref(Account.class, number))` |
| `findByEmail` on a unique column | `findBy(Customer_.EMAIL, x)` over a `unique` index |
| `findByOwner` | `listBy(Account_.OWNER, x)` over an index, as `ownedBy` above |
| `findByBalanceLessThan` | `list().where(Account_.BALANCE.lt(x))`, as `below` above |
| `OrderByIdDesc` | `list().descending()` |
| `Pageable` | `limit(n)`, `page()`, and `after(cursor)` for the next one, as `postings` above |

Pages are cursor based: `page().cursor()` is `null` after the last one, and there is no page number,
offset or total count. A condition of `where` is applied by the server while it walks the listing, so
put an index under a query that keeps few of many. Every query above needs its grant in the profile
(`list Account limit 100`, `lookup account_by_owner -> Account`).

## Auditing

Set audit fields where the object is built, as `Bank.open` does with `openedAt` and `openedBy`; there
is no `@CreatedDate`. Updates are the same: set `updatedBy` before `save`. Beside your fields, the
server keeps versions for the schema's `history` (read one with `asOf`, with `as_of allowed` in the
profile) and a change stream ([changes and history](../java/beyond.md)).

## Your own types

A record with one component is a **value type**, stored as its component: `CurrencyCode` above is a
`string(3)`. Its constructor runs on every read, so a value it refuses is a decode error. An `enum` is
stored by name, or by `@Code`. A type of a library that you cannot declare this way (`java.util.Currency`)
goes into such a record, with a method that gives it back. There is no converter registry.

## Two databases

The starter makes one `EntityDb`. For a second database declare both, and name the transaction
manager where it is not the first:

`TwoDatabases.java`:

<!-- test: guide-spring-boot/src/main/java/bank/TwoDatabases.java -->
```java
package bank;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.model.EntityDb;
import com.oliviadb.spring.client.ModelTransactionManager;
import java.net.URI;
import java.nio.file.Path;
import org.springframework.beans.factory.annotation.Qualifier;
import org.springframework.boot.autoconfigure.condition.ConditionalOnProperty;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;
import org.springframework.context.annotation.Primary;
import org.springframework.core.env.Environment;

@Configuration(proxyBeanMethods = false)
@ConditionalOnProperty("bank.archive.url")
class TwoDatabases {
    /** A holder, not an {@code OliviaDbClient} bean, which would replace the starter's client. */
    record ArchiveClient(OliviaDbClient client) implements AutoCloseable {
        @Override
        public void close() {
            client.close();
        }
    }

    @Bean
    ArchiveClient archiveClient(Environment env) {
        var builder = OliviaDbClient.builder(URI.create(env.getRequiredProperty("bank.archive.url")))
                .apiKey(env.getRequiredProperty("bank.archive.api-key"));
        String ca = env.getProperty("bank.archive.ca-file");
        if (ca != null) {
            builder.caFile(Path.of(ca));
        }
        return new ArchiveClient(builder.build());
    }

    @Bean
    @Primary
    EntityDb entities(OliviaDbClient client) {
        return EntityDb.open(client, "bank", 1, Account.class, Posting.class);
    }

    @Bean
    EntityDb archive(ArchiveClient archive) {
        return EntityDb.open(archive.client(), "bank", 1, Account.class, Posting.class);
    }

    @Bean
    @Primary
    ModelTransactionManager transactions(@Qualifier("entities") EntityDb db) {
        return new ModelTransactionManager(db);
    }

    @Bean
    ModelTransactionManager archiveTransactions(@Qualifier("archive") EntityDb db) {
        return new ModelTransactionManager(db);
    }
}
```

A service takes the second one with `@Qualifier("archive") EntityDb`, a repository of it passes it to
`super`, and `@Transactional("archiveTransactions")` runs on it. A transaction belongs to one
database: there is no commit across the two.

## 4. The web layer

`BankController.java`:

<!-- test: guide-spring-boot/src/main/java/bank/BankController.java -->
```java
package bank;

import java.math.BigDecimal;
import org.springframework.http.HttpStatus;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.RequestBody;
import org.springframework.web.bind.annotation.RequestHeader;
import org.springframework.web.bind.annotation.RequestParam;
import org.springframework.web.bind.annotation.ResponseStatus;
import org.springframework.web.bind.annotation.RestController;

@RestController
class BankController {
    record NewAccount(String number, String owner, BigDecimal balance) {}

    record Amount(BigDecimal amount) {}

    record Transfer(String from, String to, BigDecimal amount) {}

    private final Bank bank;

    BankController(Bank bank) {
        this.bank = bank;
    }

    @PostMapping("/accounts")
    @ResponseStatus(HttpStatus.CREATED)
    void open(@RequestBody NewAccount a) {
        bank.open(a.number(), a.owner(), positive(a.balance()));
    }

    @GetMapping("/accounts/{number}")
    Bank.View account(@PathVariable String number) {
        return bank.account(number);
    }

    @PostMapping("/accounts/{number}/withdrawals")
    @ResponseStatus(HttpStatus.CREATED)
    void withdraw(
            @PathVariable String number,
            @RequestBody Amount body,
            @RequestHeader("Idempotency-Key") String key) {
        bank.withdraw(number, positive(body.amount()), key);
    }

    @PostMapping("/transfers")
    @ResponseStatus(HttpStatus.CREATED)
    void transfer(@RequestBody Transfer t, @RequestHeader("Idempotency-Key") String key) {
        bank.transfer(t.from(), t.to(), positive(t.amount()), key);
    }

    @GetMapping("/accounts/{number}/postings")
    Bank.Postings postings(
            @PathVariable String number,
            @RequestParam(required = false) String after,
            @RequestParam(defaultValue = "20") int limit) {
        return bank.postings(number, after, limit);
    }

    private static BigDecimal positive(BigDecimal amount) {
        if (amount == null || amount.signum() < 0) {
            throw new IllegalArgumentException("not an amount");
        }
        return amount;
    }
}
```

`Refusals.java`:

<!-- test: guide-spring-boot/src/main/java/bank/Refusals.java -->
```java
package bank;

import com.oliviadb.client.OliviaDbException.DuplicateKeyException;
import com.oliviadb.client.OliviaDbException;
import com.oliviadb.client.OliviaDbException.UnavailableException;
import com.oliviadb.client.model.ConcurrentUpdateException;
import com.oliviadb.client.model.OutcomeUnknownException;
import org.springframework.http.HttpStatus;
import org.springframework.http.ProblemDetail;
import org.springframework.web.bind.annotation.ExceptionHandler;
import org.springframework.web.bind.annotation.RestControllerAdvice;

/** The refusals as HTTP responses, in one place. */
@RestControllerAdvice
class Refusals {
    @ExceptionHandler(AccountNotFound.class)
    ProblemDetail notFound(AccountNotFound e) {
        return problem(HttpStatus.NOT_FOUND, e);
    }

    // DuplicateKeyException: a transfer sent again finds its postings there, and moves nothing.
    @ExceptionHandler({AccountExists.class, ConcurrentUpdateException.class, DuplicateKeyException.class})
    ProblemDetail conflict(RuntimeException e) {
        return problem(HttpStatus.CONFLICT, e);
    }

    @ExceptionHandler(InsufficientFunds.class)
    ProblemDetail funds(InsufficientFunds e) {
        return problem(HttpStatus.UNPROCESSABLE_CONTENT, e);
    }

    @ExceptionHandler({IllegalArgumentException.class, OliviaDbException.InvalidRequestException.class})
    ProblemDetail invalid(RuntimeException e) {
        return problem(HttpStatus.BAD_REQUEST, e);
    }

    @ExceptionHandler(UnavailableException.class)
    ProblemDetail unavailable(UnavailableException e) {
        return problem(HttpStatus.SERVICE_UNAVAILABLE, e);
    }

    @ExceptionHandler(OutcomeUnknownException.class)
    ProblemDetail unknown(OutcomeUnknownException e) {
        return problem(HttpStatus.GATEWAY_TIMEOUT, e);
    }

    private static ProblemDetail problem(HttpStatus status, Exception e) {
        return ProblemDetail.forStatusAndDetail(status, e.getMessage());
    }
}
```

`BankApp.java`:

<!-- test: guide-spring-boot/src/main/java/bank/BankApp.java -->
```java
package bank;

import org.springframework.boot.SpringApplication;
import org.springframework.boot.autoconfigure.SpringBootApplication;

@SpringBootApplication
public class BankApp {
    public static void main(String[] args) {
        SpringApplication.run(BankApp.class, args);
    }
}
```

## 5. Run it

The schema comes from the classes. `oliviadb dev` is a server for your own machine, with a key in
`oliviadb-dev/api-key`:

<!-- test: guide-spring-boot/01-server.sh -->
```sh
mvn -B -q compile oliviadb:schema
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-spring-boot/02-run.sh -->
```sh
mvn -B -q -Dmaven.test.skip=true package
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) java -jar target/bank-1.0.jar --server.port=8971 > app.log 2>&1 &
app=$!
trap 'kill $app' EXIT
until curl -s -o /dev/null http://127.0.0.1:8971/accounts/none; do kill -0 $app; sleep 0.5; done
curl -fsS -H 'content-type: application/json' -d '{"number":"A-1","owner":"Ann","balance":100.00}' http://127.0.0.1:8971/accounts
curl -fsS http://127.0.0.1:8971/accounts/A-1
```

<!-- test: guide-spring-boot/02-run.out -->
```text
{"number":"A-1","owner":"Ann","balance":100.00}
```

### With Docker only

The image holds the server. After `mvn -B -q compile oliviadb:schema`:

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

Add `oliviadb.client.ca-file=server.pem` to `application.properties` and start the application in the
same shell.

## 6. Test it

The test starts a server of its own and points the application at it:

With Docker only, start containers where the test starts `OliviaDbServer`:

```java
database = new OliviaDbContainer("ghcr.io/oliviadb/oliviadb:0.7.1").withSchema(schema).withKey("dev", Map.of());
database.start();
registry.add("oliviadb.client.url", () -> database.httpUri().toString());
registry.add("oliviadb.client.api-key", () -> database.key("dev"));
registry.add("oliviadb.client.ca-file", () -> database.caFile().toString());
```

`BankAppTest.java`:

<!-- test: guide-spring-boot/src/test/java/bank/BankAppTest.java -->
```java
package bank;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.schema.SchemaEmitter;
import com.oliviadb.testcontainers.OliviaDbServer;
import java.io.IOException;
import java.math.BigDecimal;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Instant;
import org.junit.jupiter.api.AfterAll;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.beans.factory.annotation.Qualifier;
import org.springframework.boot.test.context.SpringBootTest;
import org.springframework.boot.test.web.server.LocalServerPort;
import org.springframework.test.context.DynamicPropertyRegistry;
import org.springframework.test.context.DynamicPropertySource;
import org.springframework.transaction.IllegalTransactionStateException;
import org.springframework.transaction.NestedTransactionNotSupportedException;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.transaction.TransactionDefinition;
import org.springframework.transaction.support.TransactionTemplate;

@SpringBootTest(webEnvironment = SpringBootTest.WebEnvironment.RANDOM_PORT)
class BankAppTest {
    static OliviaDbServer database;
    static OliviaDbServer archive;

    @DynamicPropertySource
    static void database(DynamicPropertyRegistry registry) throws IOException {
        Path schema = Path.of("target/test-schema.olv");
        Files.createDirectories(schema.getParent());
        Files.writeString(schema, SchemaEmitter.emit("bank", 1, Account.class, Posting.class));
        database = OliviaDbServer.builder().schema(schema).principal("dev").start();
        archive = OliviaDbServer.builder().schema(schema).principal("dev").start();
        registry.add("bank.archive.url", () -> archive.httpUri().toString());
        registry.add("bank.archive.api-key", archive::key);
        registry.add("bank.archive.ca-file", () -> archive.caFile().toString());
        registry.add("oliviadb.client.url", () -> database.httpUri().toString());
        registry.add("oliviadb.client.api-key", database::key);
        registry.add("oliviadb.client.ca-file", () -> database.caFile().toString());
    }

    @AfterAll
    static void stop() {
        database.close();
        archive.close();
    }

    @LocalServerPort
    int port;

    final HttpClient web = HttpClient.newHttpClient();

    @Test
    void theFlow() throws Exception {
        String ann = "{\"number\":\"A-1\",\"owner\":\"Ann\",\"balance\":100.00}";
        assertEquals(201, post("/accounts", ann, null).statusCode());
        assertEquals(409, post("/accounts", ann, null).statusCode());
        assertEquals(201, post("/accounts", "{\"number\":\"B-1\",\"owner\":\"Bob\",\"balance\":0.00}", null).statusCode());
        assertEquals(404, get("/accounts/none").statusCode());

        for (int i = 0; i < 2; i++) { // the second call is the same request: done once
            assertEquals(201, post("/accounts/A-1/withdrawals", "{\"amount\":30.00}", "w-1").statusCode());
        }
        assertEquals(422, post("/accounts/A-1/withdrawals", "{\"amount\":500.00}", "w-2").statusCode());

        String transfer = "{\"from\":\"A-1\",\"to\":\"B-1\",\"amount\":50.00}";
        assertEquals(201, post("/transfers", transfer, "t-1").statusCode());
        assertEquals(409, post("/transfers", transfer, "t-1").statusCode()); // sent again: nothing moves
        assertEquals(422, post("/transfers", transfer, "t-2").statusCode()); // 20.00 are left

        assertTrue(get("/accounts/A-1").body().contains("\"balance\":20.00"));
        assertTrue(get("/accounts/B-1").body().contains("\"balance\":50.00"));
        String postings = get("/accounts/A-1/postings").body();
        assertTrue(postings.contains("w-1") && postings.contains("t-1") && !postings.contains("t-2"), postings);
        assertEquals(400, get("/accounts/A-1/postings?after=junk").statusCode());
    }

    @Autowired Accounts accounts;
    @Autowired Bank bank;
    @Autowired EntityDb db;

    @Autowired
    @Qualifier("archive")
    EntityDb old;

    @Autowired
    @Qualifier("transactions")
    PlatformTransactionManager transactions;

    @Autowired
    @Qualifier("archiveTransactions")
    PlatformTransactionManager archiveTransactions;

    @Test
    void queries() {
        bank.open("Q-1", "Quin", new BigDecimal("5.00"));
        bank.open("Q-2", "Quin", new BigDecimal("500.00"));
        assertEquals(2, accounts.ownedBy("Quin").size());
        assertTrue(accounts.below(new BigDecimal("6.00")).stream().anyMatch(a -> a.number.equals("Q-1")));
        assertTrue(accounts.below(new BigDecimal("6.00")).stream().noneMatch(a -> a.number.equals("Q-2")));
        Account one = accounts.get(db.ref(Account.class, "Q-1"));
        assertEquals("EUR", one.currency.toCurrency().getCurrencyCode());
        assertEquals("bank", one.openedBy);
    }

    @Test
    void propagation() {
        var outer = new TransactionTemplate(transactions);
        var own = template(TransactionDefinition.PROPAGATION_REQUIRES_NEW);
        outer.executeWithoutResult(status -> {
            bank.open("P-1", "Pat", BigDecimal.ONE); // queued in the outer transaction
            own.executeWithoutResult(s -> bank.open("P-2", "Pat", BigDecimal.ONE));
            status.setRollbackOnly();
        });
        assertEquals(1, accounts.ownedBy("Pat").size()); // P-2 alone

        assertThrows(NestedTransactionNotSupportedException.class, () -> outer.executeWithoutResult(
                s -> template(TransactionDefinition.PROPAGATION_NESTED).executeWithoutResult(n -> {})));
        assertThrows(IllegalTransactionStateException.class, () -> outer.executeWithoutResult(
                s -> template(TransactionDefinition.PROPAGATION_NEVER).executeWithoutResult(n -> {})));
        assertThrows(IllegalTransactionStateException.class,
                () -> template(TransactionDefinition.PROPAGATION_MANDATORY).executeWithoutResult(n -> {}));
        outer.executeWithoutResult(s -> {
            assertTrue(db.current().isPresent());
            template(TransactionDefinition.PROPAGATION_SUPPORTS)
                    .executeWithoutResult(n -> assertTrue(db.current().isPresent()));
            template(TransactionDefinition.PROPAGATION_NOT_SUPPORTED)
                    .executeWithoutResult(n -> assertTrue(db.current().isEmpty()));
        });

        var readOnly = new TransactionTemplate(transactions);
        readOnly.setReadOnly(true);
        readOnly.setTimeout(1);
        readOnly.executeWithoutResult(s -> bank.open("P-3", "Pat", BigDecimal.ONE));
        assertEquals(2, accounts.ownedBy("Pat").size());
    }

    @Test
    void twoDatabases() {
        Account zed = new Account("Z-1", "Zed", BigDecimal.ZERO);
        zed.currency = new CurrencyCode("EUR");
        zed.openedAt = Instant.EPOCH;
        zed.openedBy = "test"; // every field that is not Optional must be set
        new TransactionTemplate(archiveTransactions).executeWithoutResult(s -> old.insert(zed));
        assertTrue(old.repository(Account.class).find(old.ref(Account.class, "Z-1")).isPresent());
        assertTrue(accounts.find(db.ref(Account.class, "Z-1")).isEmpty());
    }

    private TransactionTemplate template(int propagation) {
        var template = new TransactionTemplate(transactions);
        template.setPropagationBehavior(propagation);
        return template;
    }

    HttpResponse<String> post(String path, String body, String key) throws Exception {
        var request = HttpRequest.newBuilder(uri(path))
                .header("content-type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString(body));
        if (key != null) {
            request.header("Idempotency-Key", key);
        }
        return web.send(request.build(), HttpResponse.BodyHandlers.ofString());
    }

    HttpResponse<String> get(String path) throws Exception {
        return web.send(HttpRequest.newBuilder(uri(path)).build(), HttpResponse.BodyHandlers.ofString());
    }

    URI uri(String path) {
        return URI.create("http://localhost:" + port + path);
    }
}
```

<!-- test: guide-spring-boot/03-test.sh -->
```sh
OLIVIADB_SERVER_BIN=$(command -v oliviadb-server) mvn -B -q test
```

With Docker, an `OliviaDbContainer` with `@ServiceConnection` does the same without the properties
([testing](../../spring.md#testing-with-serviceconnection)).

## Native image

The application builds into a GraalVM native image (GraalVM 25), with the `native-maven-plugin` of the
build above:

```sh
mvn -Pnative native:compile
OLIVIADB_API_KEY=... ./target/bank
```

The starter's ahead-of-time processing and the annotation processor give the image what it needs for
the model's classes, so there is no reflection configuration of yours to write for them.

## Slice tests, repositories and settings

* **A test of one layer.** `@SpringBootTest` with `classes` naming your repositories and services, as
  above, is the test for the model. `@DataOliviaDbTest` is the slice for
  [generated types and their Spring Data repositories](../../spring.md#the-slice-test-dataoliviadbtest);
  its auto-configurations do not include the model's `EntityDb`.
* **Spring Data interfaces** (`interface .. extends Repository`) are for the
  [generated types](../../spring.md#spring-data-repositories-for-typed-aggregates). A model repository
  is your class, so its queries are methods you write and can test as ordinary code.
* **Every property** of the starter, with its default: [configuration](../../spring.md#configuration).

## Coming from Spring Data JPA

| JPA | Here |
|---|---|
| `@Entity`, `@Id` | `@Aggregate` or `@Child`, `@Key` |
| `@OneToMany(cascade=..)` | `@ChildCollection`; children are written by their own calls |
| `interface .. extends JpaRepository` | a `@Component` class that extends `Repository<T>` |
| `findById`, `findByEmail` | `get(address)`, `findBy(Customer_.EMAIL, x)` |
| dirty checking at flush | `db.save(entity)`, by you |
| lazy loading | none: name the children in the read |
| `@Version` | every `save` is guarded; `@EntityVersion` only shows the number |
| `@Transactional` | the same annotation, one attempt, reads first |
| Flyway or Liquibase DDL | the schema from the classes, [planned before it is deployed](../java/deploy.md) |

## A later request: ETag and If-Match

A client reads in one request and writes in a later one. Send the version of what you showed as the
`ETag` of the `GET` (the node's `version` in double quotes), take it back from the `If-Match` header of
the write, and give it to the write: Use `EntityDb` for it: the repository's `save` takes no version.

```java
db.save(customer, Version.parse(ifMatch.replace("\"", "")));
```

Answer 412 to the concurrent update that follows when the node was written since, and 400 to a text
that is not a version. The rules, and a program that runs them:
[transactions](../java/transactions.md#if-version).

## Production

Deploy the schema of the classes first, name the server in `oliviadb.client.url` (several nodes of a
high-availability pair are a list), give the key from your secret store and name your service in the
profile. [Health and metrics](../../spring.md#health-and-metrics).

When the database does not answer, a request is tried again for 15 seconds before your caller gets
the error, and one request may take 30 seconds. Two properties set this, for the HTTPS client and
the native protocol:

```properties
oliviadb.client.retry-for=8s
oliviadb.client.timeout=10s
```

A shorter `retry-for` gives up during a failover of a high-availability pair, which takes a few
seconds (5.7 s measured with the server's defaults): keep it above that where you run a pair.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add OliviaDB to our Spring Boot application as on the Spring
    Boot page of the SDK 2.0 guides: annotated classes as the model, repositories as components, one
    @Transactional use case, the refusals mapped in one @RestControllerAdvice, and a @SpringBootTest
    against OliviaDbServer. Run it and show me the output.
    ```
