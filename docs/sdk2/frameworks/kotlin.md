<!-- SPDX-License-Identifier: Apache-2.0 -->
# Kotlin

Kotlin uses the [Java SDK](../java/start.md): the same annotations, calls and exceptions. Two things
differ: kapt runs the annotation processor, and annotations go on the fields.

You need Java 17 or later, Maven and the `oliviadb` and `oliviadb-server` binaries on your `PATH`
([run the server](../../run.md): release archive, Homebrew or source build).

## 1. The build

kapt writes the typed constants `Account_` as Java, which names your Kotlin classes; so `javac` runs
after the Kotlin compiler.

<!-- test: guide-kotlin/pom.xml -->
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
    <kotlin.version>2.4.21</kotlin.version>
    <oliviadb.version>0.7.1</oliviadb.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>org.jetbrains.kotlin</groupId>
      <artifactId>kotlin-stdlib</artifactId>
      <version>${kotlin.version}</version>
    </dependency>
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
    <sourceDirectory>src/main/kotlin</sourceDirectory>
    <testSourceDirectory>src/test/kotlin</testSourceDirectory>
    <plugins>
      <plugin>
        <groupId>org.jetbrains.kotlin</groupId>
        <artifactId>kotlin-maven-plugin</artifactId>
        <version>${kotlin.version}</version>
        <executions>
          <!-- kapt runs the SDK's annotation processor, which writes Account_. -->
          <execution>
            <id>kapt</id>
            <goals><goal>kapt</goal></goals>
            <configuration>
              <annotationProcessorPaths>
                <annotationProcessorPath>
                  <groupId>com.olivia-db</groupId>
                  <artifactId>oliviadb-client</artifactId>
                  <version>${oliviadb.version}</version>
                </annotationProcessorPath>
              </annotationProcessorPaths>
            </configuration>
          </execution>
          <execution>
            <id>compile</id>
            <goals><goal>compile</goal></goals>
            <configuration>
              <sourceDirs>
                <sourceDir>src/main/kotlin</sourceDir>
                <sourceDir>${project.build.directory}/generated-sources/kapt/compile</sourceDir>
              </sourceDirs>
            </configuration>
          </execution>
          <execution>
            <id>test-compile</id>
            <goals><goal>test-compile</goal></goals>
          </execution>
        </executions>
        <configuration>
          <jvmTarget>17</jvmTarget>
        </configuration>
      </plugin>
      <!-- Account_ is Java that names Kotlin classes: javac runs after the Kotlin compiler. -->
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-compiler-plugin</artifactId>
        <version>3.14.0</version>
        <executions>
          <execution>
            <id>default-compile</id>
            <phase>none</phase>
          </execution>
          <execution>
            <id>java-after-kotlin</id>
            <phase>compile</phase>
            <goals><goal>compile</goal></goals>
          </execution>
        </executions>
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
      <plugin>
        <groupId>org.codehaus.mojo</groupId>
        <artifactId>exec-maven-plugin</artifactId>
        <version>3.6.3</version>
        <configuration>
          <mainClass>bank.AppKt</mainClass>
        </configuration>
      </plugin>
    </plugins>
  </build>
</project>
```

## 2. The model

A node is a class with a constructor without arguments and `@field:` annotations. Write children as
such classes too: a `@JvmRecord` data class does not pass kapt.

<!-- test: guide-kotlin/src/main/kotlin/bank/Model.kt -->
```kotlin
package bank

import com.oliviadb.client.model.Children
import com.oliviadb.client.model.Refusal
import com.oliviadb.client.schema.Aggregate
import com.oliviadb.client.schema.Child
import com.oliviadb.client.schema.ChildCollection
import com.oliviadb.client.schema.Condition
import com.oliviadb.client.schema.Field
import com.oliviadb.client.schema.Key
import com.oliviadb.client.schema.Profile
import java.math.BigDecimal

class InsufficientFunds(refusal: Refusal) : RuntimeException("insufficient funds", refusal.cause())

class AccountNotFound(refusal: Refusal) : RuntimeException("no such account", refusal.cause())

class AccountExists(refusal: Refusal) : RuntimeException("the account exists already", refusal.cause())

/** A class with a constructor without arguments; annotate the fields (`@field:`). */
@Aggregate(notFound = AccountNotFound::class, alreadyExists = AccountExists::class)
@Condition(name = "funds", value = "after balance >= 0", raises = InsufficientFunds::class)
@Profile(
    name = "app",
    service = "dev",
    settings = ["consistency strong", "idempotency keep 1d", "txn scope cross"],
    grants = [
        "get Account/{id}/**", "insert Account", "update Account/{id}", "insert Account/{id}/Posting",
        "list Account/{id}/Posting limit 100", "watch Account/{id}/**",
    ],
)
class Account() {
    @field:Key(type = "string(12)")
    lateinit var number: String

    @field:Field(number = 1, type = "string(80)")
    lateinit var owner: String

    @field:Field(number = 2, type = "decimal(12,2)")
    lateinit var balance: BigDecimal

    @field:ChildCollection
    lateinit var postings: Children<Posting>

    constructor(number: String, owner: String, balance: BigDecimal) : this() {
        this.number = number
        this.owner = owner
        this.balance = balance
    }
}

@Child(parent = Account::class, unique = true)
class Posting() {
    @field:Key(type = "string(36)")
    lateinit var ref: String

    @field:Field(number = 1, type = "decimal(12,2)")
    lateinit var amount: BigDecimal

    constructor(ref: String, amount: BigDecimal) : this() {
        this.ref = ref
        this.amount = amount
    }
}
```

## 3. The program

`runTxn` takes a `Consumer` or a `Function`, so name the one you mean.

<!-- test: guide-kotlin/src/main/kotlin/bank/App.kt -->
```kotlin
package bank

import com.oliviadb.client.OliviaDbClient
import com.oliviadb.client.model.EntityDb
import com.oliviadb.client.model.Tx
import java.net.URI
import java.util.function.Consumer

fun main() {
    val url = System.getenv("OLIVIADB_URL") ?: "http://127.0.0.1:8443"
    OliviaDbClient.builder(URI.create(url)).apiKey(System.getenv("OLIVIADB_API_KEY")).build().use { client ->
        val db = EntityDb.open(client, "bank", 1, Account::class.java, Posting::class.java)
        db.insert(Account("A-1", "Ann Baker", "100.00".toBigDecimal()))
        val account = db.ref(Account::class.java, "A-1")

        fun withdraw(ref: String, amount: String) = db.runTxn(Consumer<Tx> { tx ->
            val change = amount.toBigDecimal().negate()
            tx.increment(account, Account_.BALANCE, change)
            tx.require(account, Account_.FUNDS)
            tx.insertUnder(account, Posting(ref, change))
        })

        withdraw("p-1", "30.00")
        try {
            withdraw("p-2", "500.00")
        } catch (refused: InsufficientFunds) {
            println("refused: ${refused.message}")
        }

        val ann = db.repository(Account::class.java).get(account, Account_.POSTINGS)
        println("${ann.owner} ${ann.balance} ${ann.postings.map { "${it.ref} ${it.amount}" }}")
    }
}
```

## 4. Run it

<!-- test: guide-kotlin/01-server.sh -->
```sh
mvn -B -q compile oliviadb:schema
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-kotlin/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q compile exec:java
```

It prints:

<!-- test: guide-kotlin/02-run.out -->
```text
refused: insufficient funds
Ann Baker 70.00 [p-1 -30.00]
```

## A web service

The same model behind an HTTP service, with the HTTP server of the JDK: the accounts belong to the
caller, a write is done once however often it is sent, postings are paged, changes are streamed.
The client's part is the same under any Kotlin web framework.

### Settings

The service reads its environment once. It does not start without the key or the tokens.

| Variable | Default | What it is |
|---|---|---|
| `OLIVIADB_URL` | `http://127.0.0.1:8443` | the server |
| `OLIVIADB_API_KEY` | required | the key of the service |
| `OLIVIADB_CA_FILE` | the JDK's trust | the certificate authority of a private server certificate |
| `OLIVIADB_TIMEOUT_MS` | `5000` | how long one request to the database may take (the client alone would wait 30 s) |
| `APP_TOKENS` | required | `token=user,...`: the users of this application |
| `PORT` | `3000` | where the service listens, on 127.0.0.1 |
| `WORKERS` | `16` | requests served at once; an open event stream holds one |

Every option of the client is on [connect and configure](../java/connect.md).

<!-- test: guide-kotlin/src/main/kotlin/bank/Settings.kt -->
```kotlin
package bank

import java.nio.file.Path
import java.time.Duration

/** Everything the service takes from its environment, read once at start. */
data class Settings(
    val url: String,
    val apiKey: String,
    val caFile: Path?,
    val timeout: Duration,
    val port: Int,
    val workers: Int,
    val tokens: Map<String, String>,
) {
    companion object {
        fun read(env: Map<String, String>): Settings {
            fun required(name: String) =
                env[name]?.takeIf { it.isNotEmpty() } ?: throw IllegalStateException("$name is not set")
            return Settings(
                url = env["OLIVIADB_URL"] ?: "http://127.0.0.1:8443",
                apiKey = required("OLIVIADB_API_KEY"),
                caFile = env["OLIVIADB_CA_FILE"]?.let(Path::of),
                timeout = Duration.ofMillis((env["OLIVIADB_TIMEOUT_MS"] ?: "5000").toLong()),
                port = (env["PORT"] ?: "3000").toInt(),
                workers = (env["WORKERS"] ?: "16").toInt(),
                tokens = required("APP_TOKENS").split(",")
                    .associate { it.substringBefore("=") to it.substringAfter("=") },
            )
        }
    }
}
```

### The use cases

Under the request's key a repeated request is done once, also after a restart. An account of another
user reads as absent.

<!-- test: guide-kotlin/src/main/kotlin/bank/Bank.kt -->
```kotlin
package bank

import com.oliviadb.client.model.AlreadyCommittedException
import com.oliviadb.client.model.EntityDb
import com.oliviadb.client.model.Tx
import com.oliviadb.client.model.TxnOptions
import com.oliviadb.client.v2.Cursor
import java.math.BigDecimal
import java.util.function.Consumer

/** The account is another user's. */
class NotYours : RuntimeException()

class Bank(private val db: EntityDb) {
    private fun ref(number: String) = db.ref(Account::class.java, number)

    /** The account, when it is the caller's: another owner's account reads as absent. */
    fun own(principal: String, number: String): Account {
        val account = db.repository(Account::class.java).get(ref(number))
        if (account.owner != principal) throw NotYours()
        return account
    }

    fun open(number: String, owner: String, balance: BigDecimal) {
        db.insert(Account(number, owner, balance))
    }

    fun withdraw(number: String, amount: BigDecimal, request: String) =
        once("withdraw:$number:$request") { move(it, number, amount.negate(), request) }

    /** Both accounts or neither. */
    fun transfer(from: String, to: String, amount: BigDecimal, request: String) =
        once("transfer:$from:$request") {
            move(it, from, amount.negate(), request)
            move(it, to, amount, request)
        }

    /** A transaction under the request's key: a repeated request is done once. */
    private fun once(key: String, work: (Tx) -> Unit) {
        try {
            db.runTxn(TxnOptions.key(key), Consumer<Tx> { work(it) })
        } catch (done: AlreadyCommittedException) {
            // the same request again: it was done
        }
    }

    private fun move(tx: Tx, number: String, amount: BigDecimal, request: String) {
        val account = ref(number)
        tx.increment(account, Account_.BALANCE, amount)
        tx.require(account, Account_.FUNDS)
        tx.insertUnder(account, Posting(request, amount))
    }

    /** One page of postings and the cursor of the next one. */
    fun postings(number: String, after: String?, limit: Int): Pair<List<Posting>, String?> {
        val listing = db.repository(Posting::class.java).list(ref(number)).limit(limit)
        val page = (if (after == null) listing else listing.after(Cursor(after))).page()
        return page.items() to page.cursor()?.text()
    }
}
```

### The web layer

One place checks who calls, what was sent and how a refusal is answered.

<!-- test: guide-kotlin/src/main/kotlin/bank/Web.kt -->
```kotlin
package bank

import com.fasterxml.jackson.databind.DeserializationFeature
import com.fasterxml.jackson.databind.JsonNode
import com.fasterxml.jackson.databind.ObjectMapper
import com.oliviadb.client.OliviaDbClient
import com.oliviadb.client.OliviaDbException
import com.oliviadb.client.model.ConcurrentUpdateException
import com.oliviadb.client.model.InvalidCursorException
import com.oliviadb.client.model.OutcomeUnknownException
import com.sun.net.httpserver.HttpExchange
import java.io.IOException
import java.math.BigDecimal
import java.net.URLDecoder
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.LongAdder

/** A refusal of the web layer itself. */
class Refused(val status: Int, detail: String) : RuntimeException(detail)

/** The {@code traceparent} of the request this thread serves. */
val trace = ThreadLocal<String?>()

/** The web layer: authentication, validation, routes and the refusals as HTTP responses. */
class Web(private val bank: Bank, private val client: OliviaDbClient, private val tokens: Map<String, String>) {
    private val json = ObjectMapper().enable(DeserializationFeature.USE_BIG_DECIMAL_FOR_FLOATS)
    private val answered = ConcurrentHashMap<Int, LongAdder>()
    val sentAgain = LongAdder()

    fun serve(x: HttpExchange) {
        trace.set(x.requestHeaders.getFirst("traceparent"))
        x.use {
            try {
                route(x)
            } catch (e: Exception) {
                when (e) {
                    is Refused -> problem(x, e.status, e.message)
                    is AccountNotFound, is NotYours -> problem(x, 404, "no such account")
                    is AccountExists, is ConcurrentUpdateException -> problem(x, 409, e.message)
                    is InvalidCursorException, is OliviaDbException.InvalidRequestException -> problem(x, 400, e.message)
                    is InsufficientFunds -> problem(x, 422, e.message)
                    is OliviaDbException.UnavailableException -> problem(x, 503, "the database is not reachable")
                    is OutcomeUnknownException ->
                        problem(x, 504, "not known whether it was done: send it again with the same Idempotency-Key")
                    else -> {
                        e.printStackTrace()
                        problem(x, 500, "internal error")
                    }
                }
            } finally {
                trace.remove()
            }
        }
    }

    private fun route(x: HttpExchange) {
        val path = x.requestURI.path.removePrefix("/").split("/")
        val rest = path.drop(2).joinToString("/")
        when ("${x.requestMethod} ${path[0]}") {
            "GET healthz" -> {
                client.request("GET", "/readyz", null)
                send(x, 200, mapOf("status" to "ok"))
            }
            "GET metrics" -> {
                val text = answered.entries.joinToString("") { "bank_responses_total{status=\"${it.key}\"} ${it.value}\n" } +
                    "bank_database_retries_total $sentAgain\n"
                bytes(x, 200, "text/plain", text.toByteArray())
            }
            "POST transfers" -> {
                val who = principal(x)
                val body = body(x, "from", "to", "amount")
                val from = number(body.path("from").asText())
                bank.own(who, from)
                bank.transfer(from, number(body.path("to").asText()), amount(body, "amount"), key(x))
                send(x, 201, null)
            }
            "POST accounts" -> {
                val who = principal(x)
                if (path.size == 1) {
                    val body = body(x, "number", "balance")
                    bank.open(number(body.path("number").asText()), who, amount(body, "balance"))
                } else if (rest == "withdrawals") {
                    bank.own(who, number(path[1]))
                    bank.withdraw(path[1], amount(body(x, "amount"), "amount"), key(x))
                } else {
                    throw Refused(404, "no such resource")
                }
                send(x, 201, null)
            }
            "GET accounts" -> {
                if (path.size < 2) throw Refused(404, "no such resource")
                val account = bank.own(principal(x), number(path[1]))
                when (rest) {
                    "" -> send(x, 200, mapOf("number" to account.number, "owner" to account.owner, "balance" to account.balance))
                    "postings" -> postings(x, account.number)
                    "events" -> events(x, account.number)
                    else -> throw Refused(404, "no such resource")
                }
            }
            else -> throw Refused(404, "no such resource")
        }
    }

    private fun postings(x: HttpExchange, number: String) {
        val query = (x.requestURI.rawQuery ?: "").split("&").filter { "=" in it }
            .associate { it.substringBefore("=") to URLDecoder.decode(it.substringAfter("="), Charsets.UTF_8) }
        val limit = query["limit"] ?: "20"
        if (!limit.matches(Regex("[1-9][0-9]?|100"))) throw Refused(400, "limit is 1 to 100")
        val (items, next) = bank.postings(number, query["after"], limit.toInt())
        val page = mutableMapOf<String, Any>("items" to items.map { mapOf("ref" to it.ref, "amount" to it.amount) })
        if (next != null) page["next"] = next
        send(x, 200, page)
    }

    /** The changes of one account as server-sent events; the event id is the position to resume at. */
    private fun events(x: HttpExchange, number: String) {
        val from = x.requestHeaders.getFirst("Last-Event-ID") ?: "now"
        try {
            client.changeStream(listOf("Account/$number"), from).use { stream ->
                x.responseHeaders["Content-Type"] = "text/event-stream"
                x.sendResponseHeaders(200, 0)
                val out = x.responseBody
                out.write(": following\n\n".toByteArray())
                out.flush()
                for (event in stream) {
                    val change = event.data()
                    out.write("id: ${event.id()}\ndata: ${change["op"].asText()} ${change["path"].asText()}\n\n".toByteArray())
                    out.flush()
                }
            }
        } catch (gone: IOException) {
            // the reader left; it resumes with Last-Event-ID
        } catch (stopping: IllegalStateException) {
            // the program stops and interrupted the wait
        }
    }

    /** Who calls: the application's own users, not the database's key. */
    private fun principal(x: HttpExchange): String =
        x.requestHeaders.getFirst("Authorization")?.takeIf { it.startsWith("Bearer ") }
            ?.let { tokens[it.substring(7)] }
            ?: throw Refused(401, "a bearer token is required")

    /** The body: a JSON object with these members only. */
    private fun body(x: HttpExchange, vararg members: String): JsonNode {
        val data = x.requestBody.readNBytes(4097)
        if (data.size > 4096) throw Refused(413, "the body is too large")
        val node = try {
            json.readTree(data)
        } catch (e: IOException) {
            null
        }
        if (node == null || !node.isObject || !node.fieldNames().asSequence().all { it in members }) {
            throw Refused(400, "the body is not the expected JSON")
        }
        return node
    }

    private fun number(value: String): String {
        if (!value.matches(Regex("[A-Za-z0-9-]{1,12}"))) {
            throw Refused(400, "an account number is 1 to 12 letters, digits or hyphens")
        }
        return value
    }

    private fun amount(body: JsonNode, member: String): BigDecimal {
        val value = body.path(member).takeIf { it.isNumber }?.decimalValue()
        if (value == null || value.signum() < 0 || value.scale() > 2 || value.precision() - value.scale() > 10) {
            throw Refused(400, "an amount is not negative, with at most two decimals")
        }
        return value
    }

    private fun key(x: HttpExchange): String =
        x.requestHeaders.getFirst("Idempotency-Key")?.takeIf { it.matches(Regex("[A-Za-z0-9-]{1,36}")) }
            ?: throw Refused(400, "Idempotency-Key is required: 1 to 36 letters, digits or hyphens")

    private fun problem(x: HttpExchange, status: Int, detail: String?) =
        answer(x, status, "application/problem+json", mapOf("status" to status, "detail" to detail))

    private fun send(x: HttpExchange, status: Int, value: Any?) = answer(x, status, "application/json", value)

    private fun answer(x: HttpExchange, status: Int, type: String, value: Any?) =
        bytes(x, status, type, if (value == null) ByteArray(0) else json.writeValueAsBytes(value))

    private fun bytes(x: HttpExchange, status: Int, type: String, data: ByteArray) {
        answered.computeIfAbsent(status) { LongAdder() }.increment()
        x.responseHeaders["Content-Type"] = type
        x.sendResponseHeaders(status, if (data.isEmpty()) -1 else data.size.toLong())
        x.responseBody.write(data)
    }
}
```

### Lifecycle

One client and one `EntityDb` live as long as the process. On a stop signal the server takes no new
request, the running ones get two seconds, and the client is closed.

<!-- test: guide-kotlin/src/main/kotlin/bank/Service.kt -->
```kotlin
package bank

import com.oliviadb.client.OliviaDbClient
import com.oliviadb.client.model.EntityDb
import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import java.net.URI
import java.util.concurrent.Executors

/** One client and one EntityDb for the process, closed when it is stopped. */
fun main() {
    val settings = Settings.read(System.getenv())
    lateinit var web: Web
    val builder = OliviaDbClient.builder(URI.create(settings.url))
        .apiKey(settings.apiKey)
        .timeout(settings.timeout)
        .traceparent { trace.get() }
        .onRetry { web.sentAgain.increment() }
    settings.caFile?.let { builder.caFile(it) }
    val client = builder.build()
    val db = EntityDb.open(client, "bank", 1, Account::class.java, Posting::class.java)
    web = Web(Bank(db), client, settings.tokens)

    val server = HttpServer.create(InetSocketAddress("127.0.0.1", settings.port), 0)
    val workers = Executors.newFixedThreadPool(settings.workers)
    server.executor = workers
    server.createContext("/") { web.serve(it) }
    Runtime.getRuntime().addShutdownHook(Thread {
        server.stop(2) // no new requests; the running ones get two seconds
        workers.shutdownNow()
        client.close()
        println("stopped")
    })
    server.start()
    println("listening on ${settings.port}")
}
```

### Run it and call it

The server of section 4 is still running:

<!-- test: guide-kotlin/03-service.sh -->
```sh
mvn -B -q -Dmaven.test.skip=true package dependency:copy-dependencies -DincludeScope=runtime
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) APP_TOKENS=ann-token=ann,bob-token=bob PORT=8977
java -cp 'target/classes:target/dependency/*' bank.ServiceKt > app.log 2>&1 &
app=$!
trap 'kill $app 2>/dev/null || true' EXIT
base=http://127.0.0.1:8977
until curl -fs -o /dev/null $base/healthz; do kill -0 $app; sleep 0.3; done

# send TOKEN PATH BODY KEY: prints the status
send() { curl -s -o /dev/null -w '%{http_code}\n' -H "Authorization: Bearer $1" -H "Idempotency-Key: $4" -d "$3" $base$2; }
send ann-token /accounts '{"number":"K-1","balance":100.00}' -
send ann-token /accounts '{"number":"K-1","balance":100.00}' -
send bob-token /accounts '{"number":"K-2","balance":0}' -

curl -sN -m 20 -H 'Authorization: Bearer ann-token' $base/accounts/K-1/events > events.log &
follow=$!
until grep -q following events.log 2>/dev/null; do sleep 0.2; done

send ann-token /accounts/K-1/withdrawals '{"amount":30.00}' w-1
send ann-token /accounts/K-1/withdrawals '{"amount":30.00}' w-1
send ann-token /accounts/K-1/withdrawals '{"amount":500}' w-2
send ann-token /accounts/K-1/withdrawals '{"amount":1.005}' w-3
send bob-token /accounts/K-1/withdrawals '{"amount":1}' w-4
send nobody /accounts/K-1/withdrawals '{"amount":1}' w-5
send ann-token /transfers '{"from":"K-1","to":"K-2","amount":50.00}' t-1
curl -s -H 'Authorization: Bearer ann-token' $base/accounts/K-1; echo
curl -s -H 'Authorization: Bearer ann-token' "$base/accounts/K-1/postings?limit=1" | grep -o '"items":\[[^]]*\]'
curl -s -o /dev/null -w '%{http_code}\n' -H 'Authorization: Bearer ann-token' "$base/accounts/K-1/postings?after=junk"
curl -s -H 'Authorization: Bearer bob-token' $base/accounts/K-1; echo

until [ "$(grep -c '^data:' events.log)" -ge 4 ]; do sleep 0.2; done
kill $follow
grep '^data:' events.log | sort | uniq -c | sed 's/^ *//'
curl -s $base/metrics | grep 'status="201"'
kill $app
wait $app || true
tail -1 app.log
```

<!-- test: guide-kotlin/03-service.out -->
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
{"number":"K-1","owner":"ann","balance":20.00}
"items":[{"ref":"t-1","amount":-50.00}]
400
{"status":404,"detail":"no such account"}
1 data: insert Account/K-1/Posting/t-1
1 data: insert Account/K-1/Posting/w-1
2 data: replace Account/K-1
bank_responses_total{status="201"} 5
stopped
```

### Test it

<!-- test: guide-kotlin/src/test/kotlin/bank/BankTest.kt -->
```kotlin
package bank

import com.oliviadb.client.OliviaDbClient
import com.oliviadb.client.model.EntityDb
import java.net.URI
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Test

class BankTest {
    @Test
    fun aWithdrawalIsDoneOnceAndNeverOverdraws() {
        val url = URI.create(System.getenv("OLIVIADB_URL") ?: "http://127.0.0.1:8443")
        OliviaDbClient.builder(url).apiKey(System.getenv("OLIVIADB_API_KEY")).build().use { client ->
            val bank = Bank(EntityDb.open(client, "bank", 1, Account::class.java, Posting::class.java))
            val number = "T-${System.nanoTime() % 1_000_000}"
            bank.open(number, "ann", "10.00".toBigDecimal())

            bank.withdraw(number, "4.00".toBigDecimal(), "w-1")
            bank.withdraw(number, "4.00".toBigDecimal(), "w-1")
            assertThrows(InsufficientFunds::class.java) { bank.withdraw(number, "7.00".toBigDecimal(), "w-2") }
            assertThrows(NotYours::class.java) { bank.own("bob", number) }

            assertEquals(0, "6.00".toBigDecimal().compareTo(bank.own("ann", number).balance))
            assertEquals(1, bank.postings(number, null, 10).first.size)
        }
    }
}
```

<!-- test: guide-kotlin/04-test.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q test > test.log 2>&1 || { cat test.log; exit 1; }
grep -h 'Tests run' target/surefire-reports/*.txt | sed 's/, Time.*//' 
```

<!-- test: guide-kotlin/04-test.out -->
```text
Tests run: 1, Failures: 0, Errors: 0, Skipped: 0
```

### Metrics, traces, deployment

* `/metrics` answers the responses by status and how often the client sent a request again, in the
  Prometheus text format. The server has its own [metrics](../../observability.md).
* A caller's `traceparent` header is sent on with each request to the database. The client opens no
  span of its own for the calls of `EntityDb`.
* Deploy the schema before the program ([schema changes](../java/deploy.md)), give the key and the
  tokens from your secret store, put the service behind a proxy that terminates TLS, and use
  `/healthz` as the readiness probe.
* All requests reach the database under the service's key: the Java client has no per-request
  [on behalf of](../../network-api.md#on-behalf-of-an-end-user), so what a user may see is decided
  in `Bank`.

## Kotlin and the model

| | |
|---|---|
| optional field | `var note: Optional<String> = Optional.empty()` |
| `repo.find(..)` | returns `Optional<T>`; `.orElse(null)` for a nullable |
| calls | block; from coroutines use `withContext(Dispatchers.IO)` |
| a transaction | one thread and no suspension inside the lambda |
| Spring Boot | as on [the Java page](spring-boot.md) |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add OliviaDB to our Kotlin project as on the Kotlin page of the
    SDK 2.0 guides: model classes with @field: annotations, kapt for the metamodel, the schema from
    the Maven plugin, one client per process, the use cases apart from the web layer, the request's
    key on every write and a test. Run it and show me the output.
    ```

## A later request: ETag and If-Match

A client reads in one request and writes in a later one. Send the version of what you showed as the
`ETag` of the `GET` (the node's `version` in double quotes), take it back from the `If-Match` header of
the write, and give it to the write:

```kotlin
db.save(customer, Version.parse(ifMatch.removeSurrounding("\"")))
```

Answer 412 to the concurrent update that follows when the node was written since, and 400 to a text
that is not a version. The rules, and a program that runs them:
[transactions](../java/transactions.md#if-version).
