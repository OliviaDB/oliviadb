<!-- SPDX-License-Identifier: Apache-2.0 -->
# Plain Java

A web service with [your classes as the model](../java/model.md) and no framework: the HTTP server of
the JDK, the OliviaDB client and Maven. It is a small bank: accounts that belong to the caller, a
withdrawal that is done once however often it is sent, a transfer in one transaction, paged
postings, a stream of changes, a test, and a stop that lets the running requests finish. Use it to
see each duty by itself, or for a service that needs no framework.

The code compiles for Java 17. You need JDK 17 or later, Maven, and the `oliviadb` and
`oliviadb-server` binaries on your `PATH` ([run the server](../../run.md)).

## 1. The build

<!-- test: guide-java/pom.xml -->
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
    <dependency>
      <groupId>org.junit.jupiter</groupId>
      <artifactId>junit-jupiter</artifactId>
      <version>5.13.4</version>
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

The annotation processor writes `Account_`, the names of the fields and conditions. The Maven plugin
writes the schema from the classes.

## 2. The model

An account, its postings, one rule, and your exceptions. The profile grants exactly what the service
does; `watch` is for the stream of changes.

`Account.java`:

<!-- test: guide-java/src/main/java/bank/Account.java -->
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

<!-- test: guide-java/src/main/java/bank/Posting.java -->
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

<!-- test: guide-java/src/main/java/bank/InsufficientFunds.java -->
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

<!-- test: guide-java/src/main/java/bank/AccountNotFound.java -->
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

<!-- test: guide-java/src/main/java/bank/AccountExists.java -->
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

<!-- test: guide-java/src/main/java/bank/NotYours.java -->
```java
package bank;

/** The account is another user's. */
public class NotYours extends RuntimeException {}
```

## 3. Settings

The program reads its environment once. It does not start without the key or the tokens.

| Variable | Default | What it is |
|---|---|---|
| `OLIVIADB_URL` | `http://127.0.0.1:8443` | the server |
| `OLIVIADB_API_KEY` | required | the key of the service |
| `OLIVIADB_CA_FILE` | the JDK's trust | the certificate authority of a private server certificate |
| `OLIVIADB_TIMEOUT_MS` | `5000` | how long one request to the database may take (the client alone would wait 30 s) |
| `APP_TOKENS` | required | `token=user,...`: the users of this application |
| `PORT` | `3000` | where the service listens, on 127.0.0.1 |
| `WORKERS` | `16` | requests served at once; an open event stream holds one |

Every option of the client, with its default, is on [connect and configure](../java/connect.md).

`Settings.java`:

<!-- test: guide-java/src/main/java/bank/Settings.java -->
```java
package bank;

import java.nio.file.Path;
import java.time.Duration;
import java.util.HashMap;
import java.util.Map;

/** Everything the program takes from its environment, read once at start. */
public record Settings(
        String url, String apiKey, Path caFile, Duration timeout, int port, int workers, Map<String, String> tokens) {

    static Settings read(Map<String, String> env) {
        var tokens = new HashMap<String, String>();
        for (var pair : required(env, "APP_TOKENS").split(",")) {
            var kv = pair.split("=", 2);
            tokens.put(kv[0], kv[1]);
        }
        var ca = env.get("OLIVIADB_CA_FILE");
        return new Settings(
                env.getOrDefault("OLIVIADB_URL", "http://127.0.0.1:8443"),
                required(env, "OLIVIADB_API_KEY"),
                ca == null ? null : Path.of(ca),
                Duration.ofMillis(Long.parseLong(env.getOrDefault("OLIVIADB_TIMEOUT_MS", "5000"))),
                Integer.parseInt(env.getOrDefault("PORT", "3000")),
                Integer.parseInt(env.getOrDefault("WORKERS", "16")),
                Map.copyOf(tokens));
    }

    private static String required(Map<String, String> env, String name) {
        var value = env.get(name);
        if (value == null || value.isEmpty()) {
            throw new IllegalStateException(name + " is not set");
        }
        return value;
    }
}
```

## 4. The service

A transaction is a lambda ([transactions](../java/transactions.md)). Under the request's key a
repeated request is done once, also after a restart. An account of another user reads as absent, so
that a caller cannot find out which numbers exist.

`Bank.java`:

<!-- test: guide-java/src/main/java/bank/Bank.java -->
```java
package bank;

import com.oliviadb.client.model.AlreadyCommittedException;
import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.model.Tx;
import com.oliviadb.client.model.TxnOptions;
import com.oliviadb.client.v2.Cursor;
import java.math.BigDecimal;
import java.util.List;
import java.util.function.Consumer;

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

## 5. The web layer

One place checks who calls, what was sent and how a refusal is answered.

`Web.java`:

<!-- test: guide-java/src/main/java/bank/Web.java -->
```java
package bank;

import com.fasterxml.jackson.databind.DeserializationFeature;
import com.fasterxml.jackson.databind.ObjectMapper;
import com.oliviadb.client.ChangeEvents;
import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.OliviaDbException;
import com.oliviadb.client.OliviaDbException.UnavailableException;
import com.oliviadb.client.model.ConcurrentUpdateException;
import com.oliviadb.client.model.InvalidCursorException;
import com.oliviadb.client.model.OutcomeUnknownException;
import com.sun.net.httpserver.HttpExchange;
import java.io.IOException;
import java.math.BigDecimal;
import java.net.URLDecoder;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.LongAdder;
import java.util.regex.Pattern;

/** The web layer: authentication, validation, routes and the refusals as HTTP responses. */
final class Web {
    record NewAccount(String number, BigDecimal balance) {}

    record Amount(BigDecimal amount) {}

    record Transfer(String from, String to, BigDecimal amount) {}

    record Problem(int status, String detail) {}

    /** A refusal of the web layer itself. */
    static final class Refused extends RuntimeException {
        final int status;

        Refused(int status, String detail) {
            super(detail);
            this.status = status;
        }
    }

    /** The {@code traceparent} of the request this thread serves. */
    static final ThreadLocal<String> TRACE = new ThreadLocal<>();

    private static final Pattern NUMBER = Pattern.compile("[A-Za-z0-9-]{1,12}");
    private static final int BODY_LIMIT = 4096;

    private final Bank bank;
    private final OliviaDbClient client;
    private final Map<String, String> tokens;
    private final ObjectMapper json =
            new ObjectMapper().enable(DeserializationFeature.FAIL_ON_UNKNOWN_PROPERTIES);
    private final Map<Integer, LongAdder> answered = new ConcurrentHashMap<>();
    final LongAdder sentAgain = new LongAdder();

    Web(Bank bank, OliviaDbClient client, Map<String, String> tokens) {
        this.bank = bank;
        this.client = client;
        this.tokens = tokens;
    }

    void serve(HttpExchange x) throws IOException {
        TRACE.set(x.getRequestHeaders().getFirst("traceparent"));
        try (x) {
            try {
                route(x);
            } catch (Refused e) {
                problem(x, e.status, e.getMessage());
            } catch (AccountNotFound | NotYours e) {
                problem(x, 404, "no such account");
            } catch (AccountExists | ConcurrentUpdateException e) {
                problem(x, 409, e.getMessage());
            } catch (InsufficientFunds e) {
                problem(x, 422, e.getMessage());
            } catch (InvalidCursorException | OliviaDbException.InvalidRequestException e) {
                problem(x, 400, e.getMessage());
            } catch (UnavailableException e) {
                problem(x, 503, "the database is not reachable");
            } catch (OutcomeUnknownException e) {
                problem(x, 504, "not known whether it was done: send it again with the same Idempotency-Key");
            } catch (RuntimeException e) {
                e.printStackTrace();
                problem(x, 500, "internal error");
            }
        } finally {
            TRACE.remove();
        }
    }

    private void route(HttpExchange x) throws IOException {
        String method = x.getRequestMethod();
        String[] path = x.getRequestURI().getPath().substring(1).split("/");
        if (method.equals("GET") && path[0].equals("healthz")) {
            client.request("GET", "/readyz", null);
            send(x, 200, Map.of("status", "ok"));
        } else if (method.equals("GET") && path[0].equals("metrics")) {
            var text = new StringBuilder();
            answered.forEach((status, n) -> text.append("bank_responses_total{status=\"" + status + "\"} " + n + "\n"));
            text.append("bank_database_retries_total " + sentAgain + "\n");
            bytes(x, 200, "text/plain", text.toString().getBytes(StandardCharsets.UTF_8));
        } else if (path[0].equals("transfers") && method.equals("POST")) {
            String who = principal(x);
            var t = body(x, Transfer.class);
            bank.own(who, number(t.from()));
            bank.transfer(t.from(), number(t.to()), positive(t.amount()), key(x));
            send(x, 201, null);
        } else if (path[0].equals("accounts") && path.length == 1 && method.equals("POST")) {
            String who = principal(x);
            var a = body(x, NewAccount.class);
            bank.open(number(a.number()), who, positive(a.balance()));
            send(x, 201, null);
        } else if (path[0].equals("accounts") && path.length == 2 && method.equals("GET")) {
            send(x, 200, bank.account(principal(x), number(path[1])));
        } else if (path.length == 3 && path[2].equals("withdrawals") && method.equals("POST")) {
            bank.own(principal(x), number(path[1]));
            bank.withdraw(path[1], positive(body(x, Amount.class).amount()), key(x));
            send(x, 201, null);
        } else if (path.length == 3 && path[2].equals("postings") && method.equals("GET")) {
            bank.own(principal(x), number(path[1]));
            var query = query(x);
            send(x, 200, bank.postings(path[1], query.get("after"), limit(query.get("limit"))));
        } else if (path.length == 3 && path[2].equals("events") && method.equals("GET")) {
            bank.own(principal(x), number(path[1]));
            events(x, path[1]);
        } else {
            throw new Refused(404, "no such resource");
        }
    }

    /** The changes of one account as server-sent events; the event id is the position to resume at. */
    private void events(HttpExchange x, String number) throws IOException {
        String from = x.getRequestHeaders().getFirst("Last-Event-ID");
        try (ChangeEvents stream = client.changeStream(List.of("Account/" + number), from == null ? "now" : from)) {
            x.getResponseHeaders().set("Content-Type", "text/event-stream");
            x.sendResponseHeaders(200, 0);
            var out = x.getResponseBody();
            out.write(": following\n\n".getBytes(StandardCharsets.UTF_8));
            out.flush();
            while (stream.hasNext()) {
                var event = stream.next();
                var change = event.data();
                String line = "id: " + event.id() + "\ndata: " + change.get("op").asText() + " "
                        + change.get("path").asText() + "\n\n";
                out.write(line.getBytes(StandardCharsets.UTF_8));
                out.flush();
            }
        } catch (IOException | IllegalStateException ended) {
            // the reader left, or the program stops and interrupted the wait: resume with Last-Event-ID
        }
    }

    /** Who calls: the application's own users, not the database's key. */
    private String principal(HttpExchange x) {
        String header = x.getRequestHeaders().getFirst("Authorization");
        String who = header != null && header.startsWith("Bearer ") ? tokens.get(header.substring(7)) : null;
        if (who == null) {
            throw new Refused(401, "a bearer token is required");
        }
        return who;
    }

    private <T> T body(HttpExchange x, Class<T> type) throws IOException {
        byte[] data = x.getRequestBody().readNBytes(BODY_LIMIT + 1);
        if (data.length > BODY_LIMIT) {
            throw new Refused(413, "the body is too large");
        }
        try {
            return json.readValue(data, type);
        } catch (IOException e) {
            throw new Refused(400, "the body is not the expected JSON");
        }
    }

    private static String number(String value) {
        if (value == null || !NUMBER.matcher(value).matches()) {
            throw new Refused(400, "an account number is 1 to 12 letters, digits or hyphens");
        }
        return value;
    }

    private static BigDecimal positive(BigDecimal amount) {
        if (amount == null || amount.signum() < 0 || amount.scale() > 2 || amount.precision() - amount.scale() > 10) {
            throw new Refused(400, "an amount is not negative, with at most two decimals");
        }
        return amount;
    }

    private static String key(HttpExchange x) {
        String key = x.getRequestHeaders().getFirst("Idempotency-Key");
        if (key == null || !key.matches("[A-Za-z0-9-]{1,36}")) {
            throw new Refused(400, "Idempotency-Key is required: 1 to 36 letters, digits or hyphens");
        }
        return key;
    }

    private static int limit(String value) {
        if (value == null) {
            return 20;
        }
        if (!value.matches("[1-9][0-9]{0,2}")) {
            throw new Refused(400, "limit is 1 to 999");
        }
        return Integer.parseInt(value);
    }

    private static Map<String, String> query(HttpExchange x) {
        var query = new ConcurrentHashMap<String, String>();
        String raw = x.getRequestURI().getRawQuery();
        for (String pair : raw == null ? new String[0] : raw.split("&")) {
            var kv = pair.split("=", 2);
            if (kv.length == 2) {
                query.put(kv[0], URLDecoder.decode(kv[1], StandardCharsets.UTF_8));
            }
        }
        return query;
    }

    private void problem(HttpExchange x, int status, String detail) throws IOException {
        answer(x, status, "application/problem+json", new Problem(status, detail));
    }

    private void send(HttpExchange x, int status, Object value) throws IOException {
        answer(x, status, "application/json", value);
    }

    private void answer(HttpExchange x, int status, String type, Object value) throws IOException {
        bytes(x, status, type, value == null ? new byte[0] : json.writeValueAsBytes(value));
    }

    private void bytes(HttpExchange x, int status, String type, byte[] data) throws IOException {
        answered.computeIfAbsent(status, s -> new LongAdder()).increment();
        x.getResponseHeaders().set("Content-Type", type);
        x.sendResponseHeaders(status, data.length == 0 ? -1 : data.length);
        x.getResponseBody().write(data);
    }
}
```

The HTTP server of the JDK has no request scope. What belongs to one request is the arguments of
the handler, and the one thread-local here, the caller's `traceparent`.

## 6. The program and its lifecycle

One client and one `EntityDb` live as long as the process: both are safe to share between threads.
`EntityDb.open` checks the schema, so a service whose classes do not fit the server does not start.
On a stop signal the server takes no new request, the running ones get two seconds, and the client
is closed.

`App.java`:

<!-- test: guide-java/src/main/java/bank/App.java -->
```java
package bank;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.model.EntityDb;
import com.sun.net.httpserver.HttpServer;
import java.io.IOException;
import java.net.InetSocketAddress;
import java.net.URI;
import java.util.concurrent.Executors;

/** One client and one {@code EntityDb} for the process, closed when it is stopped. */
public final class App {
    public static void main(String[] args) throws IOException {
        var settings = Settings.read(System.getenv());
        var web = new Web[1];
        var builder = OliviaDbClient.builder(URI.create(settings.url()))
                .apiKey(settings.apiKey())
                .timeout(settings.timeout())
                .traceparent(Web.TRACE::get)
                .onRetry(retry -> web[0].sentAgain.increment());
        if (settings.caFile() != null) {
            builder.caFile(settings.caFile());
        }
        var client = builder.build();
        var db = EntityDb.open(client, "bank", 1, Account.class, Posting.class);
        web[0] = new Web(new Bank(db), client, settings.tokens());

        var server = HttpServer.create(new InetSocketAddress("127.0.0.1", settings.port()), 0);
        var workers = Executors.newFixedThreadPool(settings.workers());
        server.setExecutor(workers);
        server.createContext("/", web[0]::serve);
        Runtime.getRuntime().addShutdownHook(new Thread(() -> {
            server.stop(2); // no new requests; the running ones get two seconds
            workers.shutdownNow();
            client.close();
            System.out.println("stopped");
        }));
        server.start();
        System.out.println("listening on " + settings.port());
    }
}
```

## 7. Run it and try it

Start a development server with the schema of the classes:

<!-- test: guide-java/01-server.sh -->
```sh
mvn -B -q compile oliviadb:schema
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

Build the program, run it, and call it. An event stream is opened before the writes, so it sees
each of them:

<!-- test: guide-java/02-run.sh -->
```sh
mvn -B -q -Dmaven.test.skip=true package dependency:copy-dependencies -DincludeScope=runtime
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) APP_TOKENS=ann-token=ann,bob-token=bob PORT=8975
java -cp 'target/classes:target/dependency/*' bank.App > app.log 2>&1 &
app=$!
trap 'kill $app 2>/dev/null || true' EXIT
base=http://127.0.0.1:8975
until curl -fs -o /dev/null $base/healthz; do kill -0 $app; sleep 0.3; done

# send TOKEN PATH BODY KEY: prints the status
send() { curl -s -o /dev/null -w '%{http_code}\n' -H "Authorization: Bearer $1" -H "Idempotency-Key: $4" -d "$3" $base$2; }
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

until [ "$(grep -c '^data:' events.log)" -ge 4 ]; do sleep 0.2; done
kill $follow
grep '^data:' events.log | sort | uniq -c | sed 's/^ *//'
curl -s $base/metrics | grep 'status="201"'
kill $app
wait $app || true
tail -1 app.log
```

<!-- test: guide-java/02-run.out -->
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
1 data: insert Account/A-1/Posting/t-1
1 data: insert Account/A-1/Posting/w-1
2 data: replace Account/A-1
bank_responses_total{status="201"} 5
stopped
```

The second `w-1` is the same request: it was done once. An event arrives for each node a committed
transaction changed. The last line is the program's own, after a stop signal.

## 8. Test it

The use cases have no web types in them, so the test calls them directly, against the development
server that is running:

<!-- test: guide-java/src/test/java/bank/BankTest.java -->
```java
package bank;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.model.EntityDb;
import java.math.BigDecimal;
import java.net.URI;
import org.junit.jupiter.api.Test;

class BankTest {
    @Test
    void aWithdrawalIsDoneOnceAndNeverOverdraws() {
        var url = URI.create(System.getenv().getOrDefault("OLIVIADB_URL", "http://127.0.0.1:8443"));
        try (var client = OliviaDbClient.builder(url).apiKey(System.getenv("OLIVIADB_API_KEY")).build()) {
            var bank = new Bank(EntityDb.open(client, "bank", 1, Account.class, Posting.class));
            String number = "T-" + System.nanoTime() % 1_000_000;
            bank.open(number, "ann", new BigDecimal("10.00"));

            bank.withdraw(number, new BigDecimal("4.00"), "w-1");
            bank.withdraw(number, new BigDecimal("4.00"), "w-1");
            assertThrows(InsufficientFunds.class, () -> bank.withdraw(number, new BigDecimal("7.00"), "w-2"));
            assertThrows(NotYours.class, () -> bank.account("bob", number));

            assertEquals(0, new BigDecimal("6.00").compareTo(bank.account("ann", number).balance()));
            assertEquals(1, bank.postings(number, null, 10).items().size());
        }
    }
}
```

<!-- test: guide-java/03-test.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q test > test.log 2>&1 || { cat test.log; exit 1; }
grep -h 'Tests run' target/surefire-reports/*.txt | sed 's/, Time.*//' 
```

<!-- test: guide-java/03-test.out -->
```text
Tests run: 1, Failures: 0, Errors: 0, Skipped: 0
```

## 9. Metrics, traces and logs

* `/metrics` answers the responses by status and how often the client sent a request to the database
  again, in the Prometheus text format. The server has its own [metrics](../../observability.md).
* A caller's W3C `traceparent` header is sent on with each request to the database, so the server's
  spans join the caller's trace. The client opens no span of its own for the calls of `EntityDb`.
* The program prints a stack trace for an error it did not expect, and answers 500 without it.

## 10. Deployment

`mvn package dependency:copy-dependencies -DincludeScope=runtime` leaves the classes and the jars
under `target/`; the command of section 7 runs them. In production:

* deploy the schema before the program ([schema changes](../java/deploy.md));
* give the key and the tokens from your secret store;
* put the service behind a proxy that terminates TLS: it listens on 127.0.0.1 only;
* use `/healthz`, which asks the database's `/readyz`, as the readiness probe.

## Limits

* The tokens of `APP_TOKENS` stand in for your identity provider. All requests reach the database
  under the service's key: the Java client has no per-request
  [on behalf of](../../network-api.md#on-behalf-of-an-end-user), so what a user may see is decided
  in `Bank`.
* The event stream holds a worker thread while it is open, and the service notices that a reader
  has left when it next writes to it. A reader resumes with `Last-Event-ID`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, build our service in plain Java as on the Plain Java page of
    the SDK 2.0 guides: one client per process, the use cases apart from the web layer, the request's
    key on every write, the refusals mapped to HTTP in one place, a clean stop and a test. Run it and
    show me the output.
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
