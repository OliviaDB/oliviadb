<!-- SPDX-License-Identifier: Apache-2.0 -->
# Spring Boot

!!! tip "New in 0.7.1"
    With your own classes as the model, without generated code: [Spring Boot with the model](sdk2/frameworks/spring-boot.md).

The Spring Boot starter `com.olivia-db:oliviadb-spring-boot-starter` makes OliviaDB a part of
a Spring application, configured by `application.properties` like any other data source. It
has two sides, and an application uses one of them or both:

* **The typed client.** Data described by an OliviaDB schema (DDL), on an OliviaDB server. You
  generate Java classes from the schema (`oliviadb codegen`), set `oliviadb.client.*`, and get
  an `AggregateTemplate`, a base class for repositories (`AggregateRepository`) and a
  transaction manager for `@Transactional`. `@AsOf` reads the data as they were at an earlier
  commit.
* **DL/I databases in process.** Data described by a DBD/PSB, in a store the application
  opens itself (`oliviadb.data-dir`). Java records mapped to segments are the layouts; Spring
  Data repositories (`spring-data-oliviadb`) read and write whole database records. Each
  mapped class registers its layout in the store the first time it is written.

Both report to Spring Boot Actuator: a health indicator each and Micrometer timers. One engine,
one storage model: the server and the in-process store are the same database.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/spring.svg"

<figcaption>A Spring Boot application's services and repositories use beans the starter makes from oliviadb properties: the typed client's template and transaction manager talk to an OliviaDB server over the native protocol and HTTPS, the DL/I template and transaction manager open a store in process; health indicators and a Micrometer timer report both</figcaption>
</figure>

!!! note "Generated classes or your own"
    With Spring Data repositories, `AggregateTemplate` and `@Transactional` over generated code, use
    the `<Schema>Db` classes that `oliviadb codegen --lang java` writes, as this page does. A new
    application can also take [your own classes as the model](sdk2/frameworks/spring-boot.md), with
    `@Transactional`.

## Turn it on and off

Every switch is a property; the names are exact.

| What | On | Off |
|---|---|---|
| The typed client | `oliviadb.client.native-address` or `oliviadb.client.url` set | neither set: no client beans |
| DL/I in process | `oliviadb.data-dir` set | not set: no DL/I beans |
| Layouts registered on first write (DL/I) | default | `oliviadb.data.record-layouts=false` |
| Health indicator of the server (`oliviaDbClient`) | default, with Actuator | `management.health.oliviadb-client.enabled=false` |
| Health indicator of the store (`oliviaDb`) | default, with Actuator | `management.health.oliviadb.enabled=false` |
| Every health indicator | default | `management.health.defaults.enabled=false` (Spring Boot's own) |
| Timer `oliviadb.client.requests` (requests of the `Db` bean, not of `EntityDb` or `V2Db`) | default, with a Micrometer registry | `management.metrics.enable.oliviadb.client=false` |
| Timer `oliviadb.dli.calls`, counter `oliviadb.dli.lock.waits` | default, with a Micrometer registry | `management.metrics.enable.oliviadb.dli=false` |

The health switches are Spring Boot's (`management.health.<key>.enabled`, [Spring Boot
reference, Actuator, Endpoints, "Disabling Auto-configured Health
Indicators"](https://docs.spring.io/spring-boot/reference/actuator/endpoints.html)) with the
keys `oliviadb-client` and `oliviadb`; the timer switches are Spring Boot's per-meter property
`management.metrics.enable.<prefix>` ([Actuator, Metrics, "Per-meter
Properties"](https://docs.spring.io/spring-boot/reference/actuator/metrics.html)).

## Add it to your build

Maven Central, the version of your OliviaDB release (Java 17 or later, Spring Boot 4.2). For Spring Boot 3.5 use the artifact ids
`oliviadb-spring-boot3-starter`, `oliviadb-spring-boot3-starter-test` and `spring-data-oliviadb-boot3` (the same sources and
packages; supported versions and the upgrade note are in the Java SDK's `docs/spring-boot-versions.md`). An application on the
wrong line of Spring Boot, or on a Spring Boot older than 3.5, stops at start with a message that names the version it runs
and the artifact it needs (the client and the generated `Db` class work without the starter):

```xml
<dependency>
  <groupId>com.olivia-db</groupId>
  <artifactId>oliviadb-spring-boot-starter</artifactId>
  <version>${oliviadb.version}</version>
</dependency>
<!-- DL/I repositories (OliviaDbRepository): -->
<dependency>
  <groupId>com.olivia-db</groupId>
  <artifactId>spring-data-oliviadb</artifactId>
  <version>${oliviadb.version}</version>
</dependency>
<!-- DliTemplate, DL/I records and repositories: neither artifact above brings it. -->
<dependency>
  <groupId>com.olivia-db</groupId>
  <artifactId>oliviadb-dli-mapping</artifactId>
  <version>${oliviadb.version}</version>
</dependency>
```

Add `spring-boot-starter-actuator` for the health indicators and the timers. Tests can use
`com.olivia-db:oliviadb-spring-boot-starter-test` (`@OliviaDbTest`: a fresh store per test
class).

## An application, step by step

The steps below build one small application that uses both sides: customers on a server, parts
in a DL/I database in process. Every block runs in CI, in order, in one directory
(`tools/docs-snippets.py`, group `guide-spring`), with `oliviadb-server` and `oliviadb` on
`PATH`, Maven and a JDK 21, and `OLIVIADB_VERSION` set to the release you use.

### 1. A server with a schema

The schema declares one aggregate and a profile `app` for the application. The profile allows
reads as of an earlier version (`as_of allowed`, which `@AsOf` needs) and transactions that
write two customers at once (`txn scope cross`); see [the schema language](schema-language.md).

<!-- test: guide-spring/shop.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  name:   string(40)
  credit: decimal(12,2)
}

profile app for service "app" {
  consistency strong, as_of allowed
  txn scope cross max 2 records on (Customer)
  get    Customer/{id}/**
  list   Customer limit 100
  insert Customer
  update Customer/{id} fields(credit)
}
```

A local server for it on `127.0.0.1:8443` (HTTPS) and `127.0.0.1:7655` (native protocol), with
a test certificate and an API key, as on [Run the server](run.md):

<!-- test: guide-spring/01-server.sh -->
```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
(umask 077; openssl rand -hex 24 > api-key)
cat > config.json <<EOF2
{"listen": "127.0.0.1:8443", "native_listen": "127.0.0.1:7655", "dir": "data", "schema": "shop.olv",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < api-key)", "tenant": "shop",
               "principal": "app", "scopes": ["read", "write"]}]}
EOF2
oliviadb-server --config config.json > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fsS --cacert server.pem https://localhost:8443/readyz > /dev/null; do sleep 0.2; done
```

### 2. Generate the typed classes

<!-- test: guide-spring/02-codegen.sh -->
```sh
oliviadb schema lock shop.olv   # the field numbers: commit shop.lock with the schema
oliviadb codegen shop.olv --lang java --profile app --out src/main/java
```

This writes `Customer`, `CustomerPath`, `CustomerColl` and `ShopDb` in the package
`com.oliviadb.gen.shop.app` ([Typed clients](typed-clients.md)).

### 3. The build and the configuration

<!-- test: guide-spring/pom.xml -->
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
  <artifactId>shop</artifactId>
  <version>1.0</version>
  <properties>
    <java.version>21</java.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-spring-boot-starter</artifactId>
      <version>${oliviadb.version}</version>
    </dependency>
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>spring-data-oliviadb</artifactId>
      <version>${oliviadb.version}</version>
    </dependency>
    <!-- DL/I records and repositories: optional in the starter and Spring Data, so add it here. -->
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-dli-mapping</artifactId>
      <version>${oliviadb.version}</version>
    </dependency>
    <dependency>
      <groupId>org.springframework.boot</groupId>
      <artifactId>spring-boot-starter-actuator</artifactId>
    </dependency>
  </dependencies>
  <build>
    <plugins>
      <plugin>
        <groupId>org.springframework.boot</groupId>
        <artifactId>spring-boot-maven-plugin</artifactId>
      </plugin>
    </plugins>
  </build>
</project>
```

<!-- test: guide-spring/src/main/resources/application.properties -->
```properties
# The typed client: native protocol for the data, HTTPS for the health check.
oliviadb.client.native-address=localhost:7655
oliviadb.client.url=https://localhost:8443
oliviadb.client.api-key=${OLIVIADB_KEY}
oliviadb.client.ca-file=server.pem
oliviadb.client.db-class=com.oliviadb.gen.shop.app.ShopDb
# DL/I databases in process: the store directory and the DBDs.
oliviadb.data-dir=dli-store
oliviadb.library=classpath:dli/
spring.main.banner-mode=off
logging.level.root=warn
```

`oliviadb.client.db-class` names the generated `Db`, so that the template's reads return the
generated records. With `native-address` the data go over the native protocol and `url` serves
the health check; with `url` alone everything goes over HTTPS. `ca-file` is the PEM file of the
CA the server's certificate comes from (the JDK's trusted roots without it).

**Schema check at startup.** With `url` set, the application compares the schema name and version
the `db-class` was generated from (`ShopDb.SCHEMA`, `ShopDb.VERSION`) with those the server
serves (`schema` in `GET /v1/data/catalog`). A different one means the code and the server read
different layouts: without the check the first read of an affected node fails with a
`SchemaMismatchException`. `oliviadb.client.schema-check=warn` (the default) logs the difference
with both sides, `fail` stops the application from starting, `off` skips it. A name and version
that agree are not taken as proof: the generated class also lists the layout id of every node type
(`ShopDb.LAYOUTS`), the catalog gives the current one of each type the caller's profile shows, and a
type whose layout differs is named (a field changed without a new schema version). A server that does
not report its schema (older than this release) is not checked.

**What the typed client's key needs.** Writing needs only the `write` scope. The schema check reads
the catalog (with `url`) or the layouts (with only `native-address`), so it needs `read`: without it,
`warn` logs that the key has no read scope and the application starts, and `fail` stops the start. Give
such a key `read`, or set `oliviadb.client.schema-check` to `warn` or `off`.

* **A server that is not up.** With `warn` the application starts and logs that the check was not
  done (the lazy start of `connect-on-start=false` works with the default). With `fail` it does not
  start: a check that was asked for and cannot run (the server does not answer, there is no
  connection to ask, or the `db-class` declares no `SCHEMA` and `VERSION`) is an error that says
  why, never a silent pass.
* **Only `native-address`.** The native protocol has no catalog. The check asks the server's layout
  registry for every layout id the code lists (`GET /v1/layouts/{id}` over the protocol): a layout the
  server does not know means the code was generated from a schema that is not deployed, and `fail`
  stops the start. A schema that is newer than the code is not seen this way, because the registry
  keeps the layouts of older versions (the generated code reads them): set `url` as well to compare
  versions.
* **`db-class` of the native or HTTP class.** `<Schema>NativeDb` and `<Schema>HttpDb` (written when a
  profile has a `watch`) declare `SCHEMA`, `VERSION` and `LAYOUTS` like `<Schema>Db`; code generated
  before that is checked through the `<Schema>Db` of the same package.

The DL/I side reads every `*.dbd` (then every `*.psb`) under `oliviadb.library`. This DBD
describes parts and the stock of each part:

<!-- test: guide-spring/src/main/resources/dli/PARTDB.dbd -->
```text
         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PARTNO,SEQ,U),BYTES=6,START=1
         FIELD NAME=DESC,BYTES=14,START=7
         SEGM  NAME=STOCK,PARENT=PART,BYTES=10
         FIELD NAME=(LOC,SEQ,U),BYTES=4,START=1
         FIELD NAME=QTY,BYTES=6,START=5
         DBDGEN
         FINISH
         END
```

### 4. The code

A repository of customers: `findById`, `aggregate`, `existsById`, `findAll` and `insert` come
from `AggregateTemplateRepository` (`AggregateRepository` up to 0.5, still there as a deprecated
subclass; the Spring Data one is `com.oliviadb.data.aggregate.AggregateRepository`); updates go through the template with the generated patch.

<!-- test: guide-spring/src/main/java/com/example/shop/Customers.java -->
```java
package com.example.shop;

import com.oliviadb.gen.shop.app.Customer;
import com.oliviadb.gen.shop.app.CustomerColl;
import com.oliviadb.gen.shop.app.CustomerPath;
import com.oliviadb.spring.client.AggregateTemplateRepository;
import com.oliviadb.spring.client.AggregateTemplate;
import java.math.BigDecimal;
import org.springframework.stereotype.Repository;

/** Customers of the shop schema: find, list and insert come from AggregateRepository. */
@Repository
public class Customers extends AggregateTemplateRepository<Customer, Customer.New, String, CustomerPath, CustomerColl> {
    public Customers(AggregateTemplate<?> t) {
        super(t, Customer::key, Customer.all());
    }

    public void setCredit(String id, BigDecimal credit) {
        template.update(path(id), p -> p.setCredit(credit));
    }
}
```

A service with a transaction and a read as of a version. `@Transactional("aggregateTransactionManager")`
makes the method's writes one OliviaDB transaction: committed when the method returns,
discarded when it throws. `@AsOf` on a `long` parameter makes every read of the template
during the call a read at that commit version.

<!-- test: guide-spring/src/main/java/com/example/shop/Accounts.java -->
```java
package com.example.shop;

import com.oliviadb.gen.shop.app.Customer;
import com.oliviadb.spring.client.AggregateTemplate;
import com.oliviadb.spring.client.AsOf;
import java.math.BigDecimal;
import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

@Service
public class Accounts {
    final AggregateTemplate<?> aggregates;
    final Customers customers;

    public Accounts(AggregateTemplate<?> aggregates, Customers customers) {
        this.aggregates = aggregates;
        this.customers = customers;
    }

    /** Both customers or neither: one OliviaDB transaction, committed when the method returns. */
    @Transactional("aggregateTransactionManager")
    public void open(String a, String b, boolean fail) {
        customers.insert(new Customer.New(a, "Ada Lovelace", new BigDecimal("100.00")));
        customers.insert(new Customer.New(b, "Grace Hopper", new BigDecimal("250.00")));
        if (fail) {
            throw new IllegalStateException("failed after both inserts");
        }
    }

    /** The commit version of the customer as it is now (for a read as of it later). */
    public long version(String id) {
        return aggregates.getVersioned(Customer.key(id)).version();
    }

    /** Every read of the template in this call is made at the version given. */
    public BigDecimal creditAt(String id, @AsOf long version) {
        return customers.aggregate(id).credit();
    }
}
```

The DL/I database as Java records: the class is the record layout, as a copybook is. A
`@Child` list is read when first used, in the unit of work that read the parent.

<!-- test: guide-spring/src/main/java/com/example/shop/Parts.java -->
```java
package com.example.shop;

import com.oliviadb.data.Child;
import com.oliviadb.data.repository.OliviaDbRepository;
import com.oliviadb.dli.mapping.Field;
import com.oliviadb.dli.mapping.FieldType;
import com.oliviadb.dli.mapping.Key;
import com.oliviadb.dli.mapping.Segment;
import java.util.List;

/** The PARTDB database (src/main/resources/dli/PARTDB.dbd) as aggregates: a part and its stock. */
public interface Parts extends OliviaDbRepository<Parts.Part, String> {
    @Segment(name = "PART", database = "PARTDB", length = 20)
    record Part(
            @Key @Field(name = "PARTNO", offset = 0, length = 6) String number,
            @Field(name = "DESC", offset = 6, length = 14) String description,
            @Child List<Stock> stock) {}

    @Segment(name = "STOCK", length = 10)
    record Stock(
            @Key @Field(name = "LOC", offset = 0, length = 4) String location,
            @Field(name = "QTY", offset = 4, length = 6, type = FieldType.ZONED) long quantity) {}
}
```

<!-- test: guide-spring/src/main/java/com/example/shop/Inventory.java -->
```java
package com.example.shop;

import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

@Service
public class Inventory {
    final Parts parts;

    public Inventory(Parts parts) {
        this.parts = parts;
    }

    /**
     * The stock list is read lazily, in the unit of work that read the part: inside this method.
     * With the typed client in the same application a plain @Transactional is the typed client's
     * manager, so the DL/I side names its own.
     */
    @Transactional(transactionManager = "transactionManager", readOnly = true)
    public long onHand(String part) {
        return parts.findById(part).orElseThrow().stock().stream().mapToLong(Parts.Stock::quantity).sum();
    }
}
```

The application runs the services once and prints what happened:

<!-- test: guide-spring/src/main/java/com/example/shop/ShopApp.java -->
```java
package com.example.shop;

import com.oliviadb.data.repository.EnableOliviaDbRepositories;
import io.micrometer.core.instrument.MeterRegistry;
import java.math.BigDecimal;
import java.util.List;
import java.util.TreeMap;
import org.springframework.boot.ApplicationRunner;
import org.springframework.boot.SpringApplication;
import org.springframework.boot.autoconfigure.SpringBootApplication;
import org.springframework.boot.health.contributor.HealthIndicator;
import org.springframework.context.ApplicationContext;
import org.springframework.context.annotation.Bean;

@SpringBootApplication
@EnableOliviaDbRepositories
public class ShopApp {
    public static void main(String[] args) {
        SpringApplication.run(ShopApp.class, args).close();
    }

    @Bean
    ApplicationRunner run(Accounts accounts, Customers customers, Inventory inventory, Parts parts,
                          ApplicationContext ctx, MeterRegistry meters) {
        return args -> {
            if (!args.containsOption("switches")) {
                // @Transactional: an exception rolls both inserts back; without one both commit.
                try {
                    accounts.open("SP1", "SP2", true);
                } catch (IllegalStateException e) {
                    System.out.println("rolled back: SP1 present " + customers.existsById("SP1"));
                }
                accounts.open("SP1", "SP2", false);
                System.out.println("committed: SP1 present " + customers.existsById("SP1")
                        + ", SP2 present " + customers.existsById("SP2"));

                // @AsOf: the credit as it was at an earlier commit version.
                long before = accounts.version("SP1");
                customers.setCredit("SP1", new BigDecimal("75.00"));
                System.out.println("credit now " + customers.aggregate("SP1").credit()
                        + ", at the earlier version " + accounts.creditAt("SP1", before));
            }

            // DL/I: a part with its stock, through a Spring Data repository.
            parts.save(new Parts.Part("P100", "Bolt M8", List.of(
                    new Parts.Stock("BER1", 40), new Parts.Stock("PAR2", 15))));
            System.out.println("part P100 on hand " + inventory.onHand("P100"));

            // OliviaDB's health indicators and the typed client's request timer.
            var health = new TreeMap<String, Object>();
            ctx.getBeansOfType(HealthIndicator.class).forEach((name, h) -> {
                if (name.startsWith("oliviaDb")) health.put(name, h.health().getStatus());
            });
            System.out.println("health " + health);
            customers.existsById("SP1");
            System.out.println("oliviadb.client.requests timed " + !meters.find("oliviadb.client.requests").timers().isEmpty());
        };
    }
}
```

### 5. Run it

<!-- test: guide-spring/03-run.sh -->
```sh
mvn -B -q package -Doliviadb.version="$OLIVIADB_VERSION"
OLIVIADB_KEY=$(cat api-key) java -jar target/shop-1.0.jar
```

The failed `open` left no customer behind (Spring rolls a transaction back on a runtime
exception), the second one committed both; the credit read at the earlier version is the one
inserted; the part's stock is 40 + 15; both health indicators are up, and the client's requests
were timed:

<!-- test: guide-spring/03-run.out -->
```text
rolled back: SP1 present false
committed: SP1 present true, SP2 present true
credit now 75.00, at the earlier version 100.00
part P100 on hand 55
health {oliviaDbClientHealthIndicator=UP, oliviaDbHealthIndicator=UP}
oliviadb.client.requests timed true
```

### 6. The switches

The same application with layout registration, the server's health indicator and the client's
timer turned off, on a second store:

<!-- test: guide-spring/04-switches.sh -->
```sh
OLIVIADB_KEY=$(cat api-key) java -jar target/shop-1.0.jar --switches \
  --oliviadb.data-dir=dli-store-2 \
  --oliviadb.data.record-layouts=false \
  --management.health.oliviadb-client.enabled=false \
  --management.metrics.enable.oliviadb.client=false
```

<!-- test: guide-spring/04-switches.out -->
```text
part P100 on hand 55
health {oliviaDbHealthIndicator=UP}
oliviadb.client.requests timed false
```

The first store holds the layouts of both mapped classes, registered with their Java source
when the part was first written; the second, written with `oliviadb.data.record-layouts=false`,
holds none:

<!-- test: guide-spring/05-layouts.sh -->
```sh
# dbd, segment, bytes and the source of every layout each store holds (no header line)
for store in dli-store dli-store-2; do
  echo "$store:"
  oliviadb layouts list --store $store --lib src/main/resources/dli > layouts.txt
  awk 'NR > 1 {print "  " $3, $4, $5, $7, $8}' layouts.txt
done
```

<!-- test: guide-spring/05-layouts.out -->
```text
dli-store:
  PARTDB PART 20 java com.example.shop.Parts$Part
  PARTDB STOCK 10 java com.example.shop.Parts$Stock
dli-store-2:
```

Stop the server with `kill $(cat oliviadb.pid)`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add OliviaDB to our Spring Boot service: generate the
    typed classes from schema/shop.olv for profile app, configure oliviadb.client.* from the
    OLIVIADB_URL, OLIVIADB_NATIVE_ADDRESS and OLIVIADB_KEY environment variables, write an
    AggregateRepository per aggregate, put our multi-record writes under
    @Transactional("aggregateTransactionManager"), and show the health indicator and the
    oliviadb.client.requests timer on /actuator.
    ```

## Configuration

| Property | Default | Meaning |
|---|---|---|
| `oliviadb.client.url` | | The server's HTTPS base URI, or the nodes of an [HA pair](ha.md#client-settings-for-a-pair) separated by commas (`https://a:8443,https://b:8443`) or as a YAML list |
| `oliviadb.client.native-address` | | `host:port` of the native protocol listener (TLS) |
| `oliviadb.client.connect-on-start` | `true` | Connect and authenticate at start; `false` defers the first connection until it is needed |
| `oliviadb.client.retry-for` | `15s` | How long a request that was not done is tried again before the caller gets the error |
| `oliviadb.client.timeout` | `30s` | The timeout of one request |
| `oliviadb.client.api-key` | | An API key (`Authorization: Token`) |
| `oliviadb.client.token` | | A fixed bearer token (JWT) sent for the process lifetime instead of an API key; for tokens that expire and renew, use `oliviadb.client.oauth2-registration-id` or an `OliviaDbTokenSupplier` bean |
| `oliviadb.client.oauth2-registration-id` | | A Spring Security OAuth2 client registration: its access token is sent, and renewed |
| `oliviadb.client.ca-file` | the JDK's roots | PEM file of the CA of the server's certificate |
| `oliviadb.client.server-name` | the address's host | The name the server's certificate must carry |
| `oliviadb.client.db-class` | `com.oliviadb.client.dsl.Db` | The generated `Db` class |
| `oliviadb.client.schema-check` | `warn` | At startup: `off`, `warn` or `fail` when the server serves another schema name or version than the `db-class` was generated from (with `url`), or does not know its layouts (with only `native-address`); `fail` also stops the start when the check cannot run |
| `oliviadb.data-dir` | | The DL/I store directory (opened in process) |
| `oliviadb.library` | `classpath:dli/` | Where the DBD and PSB sources are |
| `oliviadb.runtime` | `EBCDIC` | The programs' encoding: `EBCDIC`, `ASCII_BE`, `ASCII_LE` |
| `oliviadb.sync` | `true` | Every commit durable when it returns |
| `oliviadb.online` | `false` | Online region semantics (ROLB backs out and goes on) |
| `oliviadb.lock-wait-retries`, `oliviadb.lock-wait-millis` | `1000`, `5` | A DL/I call that waits for another program's lock: how often it is tried again, and the pause in milliseconds |
| `oliviadb.partitions`, `oliviadb.haldb-control` | | HALDB (OliviaDB Enterprise): the partitions as DBRC command text, and the HALDB control statements |
| `oliviadb.randomizers.<module>` | | `OLVHASH1`, OliviaDB's own randomizing module, for the module of an HDAM or PHDAM database as `RMNAME=` names it (`[*]`: every module not named) |
| `oliviadb.data.psb-prefix` | `OLVSD` | Names of the PSBs generated from the mapping (`OLVSDA`, `OLVSDG`) |
| `oliviadb.data.record-layouts` | `true` | Register each mapped class's layout on its first write |
| `oliviadb.client.aggregate-mappings` | `auto` | With `db-class`: take the mappings generated beside the `Db` class; `off` does not |
| `oliviadb.client.primary-transaction-manager` | `model`, else `aggregate` | Which manager a plain `@Transactional` uses when there are several: `model`, `aggregate` or `dli` |
| `oliviadb.model.schema` | | The name of the deployed schema; setting it makes the `EntityDb` bean from your `@Aggregate`, `@Child` and `@Projection` classes and `modelTransactionManager` ([Spring Boot with the model](sdk2/frameworks/spring-boot.md)) |
| `oliviadb.model.version` | `1` | The version of the deployed schema |
| `oliviadb.model.packages` | the application's packages | Where the model's classes are |

With `oliviadb.client.url` or `native-address` the model uses the same connection, key and
certificate as the typed client.

## Transactions

* **One manager per side.** With only the typed client, `aggregateTransactionManager` is the
  application's transaction manager and a plain `@Transactional` uses it. With only DL/I in
  process, the DL/I manager (bean `transactionManager`) is. With both in one application (as in
  this guide) an unqualified `@Transactional` gets `aggregateTransactionManager`, so a DL/I
  method names its manager, `@Transactional("transactionManager")` (this guide's `Inventory`
  does), and the typed client's transactions need no name. Set
  `oliviadb.client.primary-transaction-manager=dli` to make the DL/I manager the default
  instead (the 0.5 choice; OliviaDB/oliviadb#260).
* **What a transaction holds.** The template's writes inside the method are sent together at
  commit: all or none. A write of the template inside the other manager's transaction, or in a
  read-only one, is refused instead of being sent on its own. What one transaction may write is
  the profile's `txn scope` (one aggregate record unless it says `cross`).
* **Reactive return types are refused.** `aggregateTransactionManager` is not a reactive
  transaction manager: its transaction belongs to the calling thread, while the writes of a
  method that returns a `Mono`, `Flux` or other reactive type run later, at subscription, on other
  threads. `@Transactional` on such a method fails at the call with `IllegalTransactionStateException`
  ("AggregateTransactionManager is not reactive") instead of committing an empty transaction around
  the assembly of the pipeline and leaving the writes outside any transaction. In a WebFlux
  application make the method return a plain value (run it on `Schedulers.boundedElastic()`), or
  open the transaction inside the pipeline with `AggregateTransactionManager.executeAndReturnCommit`.
  The check finds the method by the name Spring gives the transaction (`Class.method`): an overload
  with a reactive return type refuses the others of the same name too.
* **Nested.** `PROPAGATION_NESTED` inside a transaction is refused with
  `NestedTransactionNotSupportedException`: it needs savepoints, which the server does not
  have. Use REQUIRED to join the outer transaction, or REQUIRES_NEW for an independent one.
* **Reads are outside the transaction.** Only the writes are held and sent at commit. A read in
  the method (the template's `get`, `find`, `tree`, `list`, a repository's `findById`) goes to the
  server at once: it sees what is committed, not the writes of the same transaction, and two reads
  of one transaction may see different versions. There is no read-your-writes and no snapshot for
  the transaction. Where the method must act on what it read, put the condition in the commit:
  `unchangedSince` (below) or a `check` of the transaction.
* **Read your writes.** Three cases, one rule each:
    * *Inside the transaction*: a read does not see the transaction's own uncommitted writes
      (above). Read first, then write, or keep the values you wrote in a variable.
    * *After `@Transactional` returned*: the commit is done, and a read of a profile with
      `consistency strong` (the default) sees it, on whichever method or thread asks.
    * *A profile with `consistency follower`*: a read may be served by a follower that has not
      applied the commit yet. The Java template does not send `min_version`, so it cannot wait
      for the commit's version. A service that reads its own writes uses a profile with
      `consistency strong` for those reads (a second template, or one profile for the service);
      keep `follower` for listings and reports that may be a little old. See
      [Consistency and transaction scope](consistency-transactions.md#consistency-how-current-a-read-is).
* **Optimistic checks.** `AggregateTemplate.unchangedSince(path, version)` makes the commit
  depend on a node being as it was at `version` (from `getVersioned`).
* **Exceptions.** A refusal of the server is the same Spring exception at a commit, in a
  repository and in a `@Repository` bean (`AggregateExceptionTranslator`, a
  `PersistenceExceptionTranslator` that the starter registers); the server's exception is its cause:

  | Status | Exception |
  |---|---|
  | 403 | `PermissionDeniedDataAccessException` |
  | 404 | `DataRetrievalFailureException` |
  | 409 | `DuplicateKeyException`; one that a unique index refused is a `DuplicateIndexKeyException` (a subtype) with `index()` and `existingPath()` |
  | 412, 410 | `OptimisticLockingFailureException` (the node changed since it was read, or the version is older than the history kept) |
  | 412 of a failed `check` | `ConditionFailedException`, a subtype of the one above: `field()`, `path()`, `expected()`. A refusal of the data ("account closed", "insufficient funds"), not a lost update: catch it first |
  | 400, 413, 422 | `InvalidDataAccessApiUsageException` |
  | 429, 503 | `TransientDataAccessResourceException` (nothing was applied; try again later) |
  | 504 and a connection lost after the request was sent | `OutcomeUnknownDataAccessException` (the write may have been applied: read before trying again) |
  | others | `DataAccessResourceFailureException` |

  The template raises the same Spring exceptions outside a transaction as at a commit (since 0.6.0;
  0.5.x threw the client's `OliviaDbException` subtypes there, so a `catch (OliviaDbException e)`
  around a template call has to become a catch of the Spring exception: see
  [Upgrading to 0.6.0](upgrade-0.6.md)). The `OliviaDbException` is the cause.
* **DL/I.** Commit is the sync point; rollback ends the programs abnormally, so their updates
  are discarded. Read-only transactions run the read-only program (PROCOPT=G).

## Spring Data repositories for typed aggregates

Add `com.olivia-db:spring-data-oliviadb` alongside the starter and annotate a configuration class
with `@EnableAggregateRepositories` to declare `com.oliviadb.data.aggregate.AggregateRepository<M, ID>`
interfaces for typed aggregate roots (`ListCrudRepository` and `ListPagingAndSortingRepository`).

* **Blocking, not reactive.** There are no reactive repositories (`ReactiveCrudRepository`): in a
  reactive application call these from a scheduler for blocking work.
* **Generated repositories (`--spring`).** Pass `--spring` to `oliviadb codegen --lang java` to
  emit `<Aggregate>Repository` interfaces and a `<Schema>Repositories` `@Configuration` class
  registering an `AggregateMapping` bean for each root aggregate whose profile grants `get` and
  `list`. Full CRUD (`insert`, `update` of insert fields, and `delete` besides) gives
  `AggregateMapping.of`; a profile without `delete` or `update` gives `AggregateMapping.appendOnly`
  (reads and `save` of a new entity); one without `insert` gives `AggregateMapping.readOnly`. The writes
  a repository lacks throw `UnsupportedOperationException` that names the missing grant, instead of a
  403 from the server:

  ```sh
  oliviadb codegen shop.olv --lang java --profile app --spring --out src/main/java
  ```

  The command runs in CI as the group `guide-codegen`, on this schema and profile:

  <!-- test: guide-codegen/shop.olv -->
  ```text
  schema shop version 1

  aggregate Shelf {
    key id: string(12)
    label: string(40)
  }

  aggregate Item {
    key sku: string(12)
    name: string(40)
    price: decimal(9,2)
  }

  aggregate Ledger {
    key account: string(12), seq: int32
    note: string(40)
  }

  profile app for service "app" {
    get Item/{sku}
    list Item limit 100
    insert Item
    update Item/{sku} fields(name, price)
    delete Item/{sku}
    get Shelf/{id}
    list Shelf limit 100
    insert Shelf
    get Ledger/{account}
    list Ledger limit 100
  }
  ```

  <!-- test: guide-codegen/10-spring.sh -->
  ```sh
  oliviadb schema lock shop.olv   # the field numbers: commit shop.lock with the schema
  oliviadb codegen shop.olv --lang java --profile app --spring --out src/main/java > spring.out 2>&1
  d=src/main/java/com/oliviadb/gen/shop/app
  # A repository for the root with full CRUD, one that only appends, none for the two-part key.
  grep -q 'AggregateMapping.of(' $d/ShopRepositories.java
  grep -q 'AggregateMapping.appendOnly(' $d/ShopRepositories.java
  test -f $d/ItemRepository.java && test -f $d/ShelfRepository.java
  test ! -f $d/LedgerRepository.java
  # Each repository that is not the full one is named with its reason.
  grep -q -- '--spring: the repository for Shelf is append-only: the profile has no `delete` grant' spring.out
  grep -q -- '--spring: no repository for Ledger: its key has 2 parts' spring.out
  ```

  A repository that is not the full one is named with the reason, one line each: `--spring: the
  repository for Shelf is append-only: the profile has no `delete` grant on it; ...`. A root that gets
  none is named too: `--spring: no repository for Ledger: its key has 2 parts, ...`. The reasons for
  none are a key of more than one part, a twin, and a missing `get` or `list` grant. A variant that
  reads and writes differently, or an insert field that is masked, gives a read-only repository:
  `save` of it throws `UnsupportedOperationException` and nothing is sent. Change such a node with
  `template.update(path, patch)`. A mapping of your own whose `save` is a `put` of the whole node
  is refused by the server (`InvalidDataAccessApiUsageException`, `reason: "masked-value"`) when a
  field its profile sees only masked has a value.

* **Mappings register themselves.** With `oliviadb.client.db-class` set to the generated `Db` (for
  example `BankNativeDb`), the `<Schema>Repositories` class in the same package is registered by
  the auto-configuration of `spring-data-oliviadb`: no `@Import`, once even when it is also scanned
  or imported. `oliviadb.client.aggregate-mappings=off` turns it off.
* **`Fetch`: a root with its tree.** `findById(id)` reads the root and its child collections are
  `Children` that say they were not read (`Children.isRead`). `findById(id, Fetch.tree())` reads the
  root with its subtree in one trip, `Fetch.tree(50)` cuts each child collection at 50 (`isCut`,
  `next`). The mapping needs the tree read (`withTree(Customer::key)`); without it the call throws
  `UnsupportedOperationException` naming it, before anything is sent.

* **Reads need no `as_of allowed`.** `count()`, `findAll()`, `streamAll()`, the pages of
  `findAll(Pageable)`, a `Window` and the derived queries (`findByIdStartingWith`,
  `findByIdBetween`) read each page after the first at the first page's version when the profile
  allows reads as of a version, and without it when it does not (the server's 403 for `as_of` is
  answered by reading again without it). Without the grant the pages are not one snapshot: a node
  written meanwhile may be read or missed; grant `as_of allowed` where one snapshot matters.
  `findAllAfter(cursor, limit, version)` and `@AsOf` ask for a version and need the grant.
* **Key ranges are in the server's order.** `findByIdBetween` compares string keys by their UTF-8
  bytes, as the server orders them, not by `String.compareTo` (UTF-16 units, which puts U+1F600
  before U+E000).

* **Optimistic locking (`@Version`).** A `Long` or `long` property annotated with Spring Data's
  `@org.springframework.data.annotation.Version` ([Spring Data Commons Reference, Object Mapping](https://docs.spring.io/spring-data/commons/reference/object-mapping.html))
  is automatically populated with the node's server commit version on reads (`findById`, listings,
  scroll windows) and after standalone `save`/`saveAll` commits, and automatically adds
  `unchangedSince` on `save` and `delete`. A stale write fails with
  `OptimisticLockingFailureException`.
  `save` follows Spring Data's entity state detection ([Spring Data Commons Reference, Entity
  State Detection Strategies](https://docs.spring.io/spring-data/commons/reference/is-new-state-detection.html)):
  an entity that is `Persistable` and new, or whose `@Version` is `null` (`0` for a primitive), is
  inserted, and an insert of a key that exists fails with `DuplicateKeyException` and writes
  nothing; any other entity is an update of the stored node. An entity without `@Version` and
  without `Persistable` (a generated record has no version component) carries nothing that tells
  it from a stored one (the application assigns the id), so `save` inserts it: an existing key is
  a `DuplicateKeyException` and the stored aggregate is not touched, never a silent overwrite.
  `save` of a new entity writes the whole aggregate it holds: the root and then the children of the
  model, in the same transaction, for every child type the profile may insert (the generated
  mapping does it with `withChildren`). A child type the profile cannot insert as the model was read
  (no `insert` grant, a key the server assigns, fields that differ) makes `save` fail with
  `InvalidDataAccessApiUsageException` when the entity holds any of it; a hand-written mapping
  without `withChildren` refuses an entity that holds children. Nothing is dropped silently.
  `upsert(entity)` and `upsertAll(entities)` are the calls that write the root over what is stored
  (the transaction's `put`: the fields the model has are set, the children are not replaced), also
  for an entity that has a version (which is then sent as the condition). To update with a check,
  add a `Long @Version` component to a record of your own, or implement `Persistable`.
  The version a listed node carries is the version of the listing's snapshot, the one it was read
  as it is. The server states no other version of a node (a `GET` of it answers the snapshot's too),
  and `unchangedSince` at that version is exactly "unchanged since it was read".
* **Auditing (`AuditorAware`).** Properties annotated with `@CreatedDate`, `@LastModifiedDate`,
  `@CreatedBy`, and `@LastModifiedBy` ([Spring Data Commons Reference, Auditing](https://docs.spring.io/spring-data/commons/reference/auditing.html))
  are populated on `save` and `saveAll` (for both Java records and mutable classes) using an
  optional `AuditorAware<?>` bean and an optional `DateTimeProvider` bean. Creation fields are
  set when the entity is new and preserved on updates.
* **Derived queries and key prefix listing.** Queries that map to a key or declared index are
  verified at startup (unindexed filters are refused): exact id, leading composite key part,
  unique or non-unique index lookups, scalar key ranges (`Between`, `GreaterThan`,
  `LessThanEqual`), `Top`/`First` limits, and `findByIdStartingWith(String prefix)` over
  ascending `String` keys.
* **`Window` / `KeysetScrollPosition` scrolling.** `findAll(ScrollPosition, Limit)` and derived
  queries returning `Window<M>` with `ScrollPosition` ([Spring Data Commons Reference, Scrolling](https://docs.spring.io/spring-data/commons/reference/repositories/scrolling.html))
  map `KeysetScrollPosition` directly to OliviaDB listing continuation tokens (`next` / `after`)
  and snapshot versions (`as_of`), working with `WindowIterator`. Backward keyset scrolling is
  refused with `IllegalArgumentException`.

### Read-only and append-only mappings

`AggregateMapping.of` needs `get`, `list`, `insert`, `update` and `delete`. For a profile that grants less,
bind `AggregateMapping.readOnly(type, idType, "id", Shelf::id, Shelf::key, Shelf.all())` (reads, derived
queries and scrolling) or `AggregateMapping.appendOnly(..., Shelf.all(), m -> new Shelf.New(...))` (also
`save` of a new entity; an existing key is a `DuplicateKeyException`). `delete`, `upsert` and `save` of an
existing entity throw `UnsupportedOperationException` that names the missing grant, so the call fails where
it is written and not as a 403 from the server. `oliviadb codegen --spring` writes these mappings by
itself when the profile grants less (one line says which).

The one limit: `codegen --spring` writes no repository for a root with a composite key (`--spring: no
repository for Posting: its key has 2 parts, and a repository takes a one-part id`), whatever the
profile grants, so it writes no append-only mapping for it either. Write that mapping by hand: the id
type of `AggregateMapping` is yours, so a record of the key parts will do:

```java
public record PostingId(String account, String seq) {}

@Bean
AggregateMapping<Posting, PostingId> postingMapping() {
    return AggregateMapping.appendOnly(Posting.class, PostingId.class, "seq",
            Posting::idOf,                    // the id of a model
            id -> new PostingNode(...),       // the node path of an id
            PostingColl.all(),                // the collection the profile may list and insert into
            p -> new NewPosting(...));        // the insert model
}
```

### Child repositories: `ChildRepository`

A child type (a book under a shelf, a posting under an account) has no repository of its own in the
root's sense: it is read by a composite id and listed under its parent. Bind it with
`AggregateMapping.child` and declare a `ChildRepository<M, ID, P>` (`P` is the parent's id):

```java
public record BookId(String shelf, String isbn) {}

@Bean
AggregateMapping<ShelfBook, BookId> books() {
    return AggregateMapping.child(ShelfBook.class, BookId.class, String.class, "isbn",
            ShelfBook::idOf,                 // the id of a model (a generated model keeps its path)
            BookId::shelf,                   // the parent part of an id
            id -> new BookNode(...),         // the node path of an id
            shelf -> new BookColl(...),      // the collection under a parent
            b -> new NewBook(b.isbn(), b.title(), b.price()))
        .withDelete(id -> new BookNode(...));    // only when the profile grants the delete
}

public interface Books extends ChildRepository<ShelfBook, BookId, String> {}

books.findAllByParent("s1");                                          // all, ascending key order
books.findAllByParent("s1", ScrollPosition.keyset(), Limit.of(50));   // a Window
books.save(newBook);   // inserts; an existing key is a DuplicateKeyException
```

The repository has `findById`, `existsById`, `save`, `saveAll`, `deleteById`, `delete` and
`findAllByParent` (list, stream, window); nothing across parents, because the server lists a
collection only under its parent. The mapping reads and inserts; an update of an existing child and
a delete are refused with an `UnsupportedOperationException` that names the missing grant, until the
delete is bound with `withDelete`. A window is at most the profile's limit for that listing. A
`ChildRepository` on the mapping of a root, or a root repository on a child mapping, is refused when
the context starts.

`save` finds the parent through the id function you gave the mapping: it applies that function to the
model, and `parentOf` to the id. The id function of a generated child model reads the parent and the child key
from the `path` the model was read at, and a model built in code has no `path`. So
`save(new Tag("pink", "p"))` throws `NullPointerException`: through a `ChildRepository`, only children read
from the server can be saved. To insert a new child, use the template and the parent's collection
(`template.insert(new BookColl(...), new NewBook(...))`). Still open (OliviaDB/oliviadb#327): the newest N
children (a descending listing, #324), derived queries and index lookups on a `ChildRepository`
(refused when the context starts), counts over a parent, and child mappings from `codegen --spring`.

### Reading a root with its tree: `Fetch`

`findById(id)` reads the root; its child collections are `Children` that report `isRead() == false`.
`findById(id, Fetch.tree())` reads the root with its subtree in one round trip, and `Fetch.tree(50)`
cuts each child collection at 50 children (`Children.isCut()` and `Children.next()` say so):

```java
Optional<Customer> customer = customers.findById("C1", Fetch.tree(50));
```

The mapping needs the profile's tree read: generated mappings bind it where the profile grants it, and
a hand-written one calls `withTree(Customer::key)`. Without it, a tree fetch throws
`UnsupportedOperationException` that names `withTree`, before anything is sent. The read of a missing
root is empty, as for `findById(id)`; the version of the root is the version the tree was read at.

### `check`, `updateAs` and `getAll` in the template

`AggregateTemplate` has the transaction operations that need no `Txn`:

* `check(path, w -> w.balance(Order.GE, 0))` makes the commit fail with `ConditionFailedException` when
  the comparison does not hold. It needs a transaction: outside one it throws `IllegalStateException`
  (`check outside a transaction: use @Transactional("aggregateTransactionManager")`), because a check
  has nothing to be atomic with.
* `updateAs(path, p -> p.addBalance(-30), Account.Added.BALANCE)` adds to a field and returns a `Bound`
  whose `value()` is the field's new value. In a `@Transactional` method the value exists once the
  outermost transaction has committed, so return the `Bound` (or read it after the call returns);
  `value()` before that fails with a message that says so. Outside a transaction `updateAs` is a
  transaction of its own, and the value is there when it returns. Of the two, only `updateAs` does
  this; `check` does not.
* `getAll(paths)` reads up to 100 nodes of one type in one request and one snapshot; a node that is
  not there is an item with a 404 error. Like every read of the template it is outside the transaction.

## Testing with `@ServiceConnection`

Add `com.olivia-db:oliviadb-testcontainers` and `org.springframework.boot:spring-boot-testcontainers`
to test scope, and annotate an `OliviaDbContainer` with `@ServiceConnection` ([Spring Boot
Reference, Service Connections](https://docs.spring.io/spring-boot/reference/testing/testcontainers.html#testing.testcontainers.service-connections)):

```java
@SpringBootTest
@Testcontainers
class ShopTest {
    @Container
    @ServiceConnection
    static OliviaDbContainer db = new OliviaDbContainer("ghcr.io/oliviadb/oliviadb:0.7.1")
            .withSchema(Path.of("src/main/resources/shop.olv"))
            .withKey("app", Map.of());
}
```

The starter registers an `OliviaDbConnectionDetails` bean from the container automatically
(native address, HTTPS URL, CA certificate file, and the default principal's API key — the first
registered key, or the one chosen with `withDefaultPrincipal`), so no `oliviadb.client.*`
connection properties are needed in tests. See [Testing](testing.md) for NDJSON fixtures and
restart-free `freshTenant` sessions.

To make the beans of a `@SpringBootTest` themselves use a fresh tenant, give the container
`withFreshTenantConnection(principal)` (before it starts): the connection details then carry that
tenant's bearer token instead of the default key, and `db.connectionTenant()` is the same tenant, for
seeding it. See [Testing](testing.md).

### The slice test `@DataOliviaDbTest`

`@DataOliviaDbTest` (`com.oliviadb.data.test`, in `spring-data-oliviadb`; its test dependencies
`spring-boot-test`, `spring-boot-test-autoconfigure` and `spring-test` are optional there, so add them
to the application's test scope) loads the data layer only, as `@DataJpaTest` does for JPA:

```java
@DataOliviaDbTest
@Import(MyMappings.class)          // your own AggregateMapping @Configuration, see below
class LedgerRepositoryTests {
    @Container @ServiceConnection
    static OliviaDbContainer db = new OliviaDbContainer("ghcr.io/oliviadb/oliviadb:0.7.1");

    @Autowired CustomerRepository customers;
    @Autowired AggregateTemplate<?> template;
}
```

The application's `@SpringBootConfiguration` is found and its `@EnableAggregateRepositories` registers the
repositories. The auto-configuration is limited to the aggregate client (client, Jackson module, exception
translation, transaction manager) and the generated mappings of `oliviadb.client.db-class`; the DL/I
store's is not part of it. The `@Component` classes of the scan (services, controllers) are left out;
`includeFilters` and `excludeFilters` change that, and `useDefaultFilters = false` keeps them all. The
list is `META-INF/spring/com.oliviadb.data.test.AutoConfigureDataOliviaDb.imports`, also usable alone as
`@AutoConfigureDataOliviaDb`.

The slice also leaves out the application's own `@Configuration` class that declares `AggregateMapping`
beans, and its `AggregateTemplateRepository` beans: it filters the component scan, as Spring Boot's
slices do ([Spring Boot reference, Testing, "User Configuration and
Slicing"](https://docs.spring.io/spring-boot/reference/testing/spring-boot-applications.html): test
slices exclude `@Configuration` classes from scanning). Name them with `@Import`, as above. The slice
starts with Spring Boot Actuator on the class path too (fixed in 0.6.4, OliviaDB/oliviadb#573: the
readiness group's addition of the client's health indicator is left as it is).

The test does **not** roll back: a transaction of the aggregate transaction manager sends its
operations when it commits, so a rollback would only mean "never sent", and a repository would read back
nothing. Give each test its own tenant (`OliviaDbContainer.freshTenant`) or its own keys.

## Reads as of a version

`com.oliviadb.spring.client.AsOf` on a `long` parameter of a Spring bean's method: the
template's reads during the call are made at that commit version, the data as they were then.
Writes are not affected; a null `Long` reads the current data; a negative version is refused
with `IllegalArgumentException` (it would travel as an unsigned number). The profile must say `as_of
allowed`, else the server answers 403. For DL/I repositories, `com.oliviadb.data.AsOf` on a
query method's parameter does the same in a read-only program of its own
([Java SDK, Spring Data OliviaDB](https://github.com/OliviaDB/oliviadb-java/blob/main/docs/java.md#spring-data-oliviadb)).

## Layouts registered on first use

Each mapped DL/I class is a layout. Before every insert and replace, the class's layout and
its Java source (the `@Segment` and `@Field` lines) go with the call; the store registers the
layout the first time it sees it and records it with every version written, in process and
through a DL/I server alike. The change stream, the JSON export and the SQL projection then
decode the bytes by it, and `oliviadb layouts list` shows where it came from ([Layouts and
copybooks](layouts.md)). Nothing is registered by hand.

## Who a request is from

The application authenticates to OliviaDB as itself: its API key or token names a principal, and that
principal's [profile](identity-access.md) says what the service may read and write. What each of your
users may see is decided in the application, with Spring Security: check the user before the call, and
take the keys and filters you pass from the authenticated user, not from the request's parameters.

The starter's client cannot send a request in an end user's name. **An `OliviaDbTokenSupplier` must
never read the current user** (`SecurityContextHolder`): the client keeps the token until shortly
before it expires, or a 401, and shares it between all threads, so one user's token would be sent with
another user's request. Where the server itself must apply a user's rules, make one client per user,
or call the [HTTP API](network-api.md#on-behalf-of-an-end-user) with the service's key and the user's
token in `OliviaDB-On-Behalf-Of`.

## Docker Compose

The starter has no service connection for Spring Boot's Docker Compose support: start the server with
your `compose.yaml` and set the `oliviadb.client.*` properties (address, API key, CA file) yourself.
For tests, `@ServiceConnection` sets them from a container ([Testing](#testing-with-serviceconnection)).

## Health and metrics

* `oliviaDbClient`: up when the server's `GET /readyz` answers 200 and an authenticated read of
  the data catalog (`GET /v1/data/catalog`) succeeds with the client's key (down, with the detail
  `httpCatalogStatus`, when the key is refused with 401). A key that may not read the catalog (403: a
  service that only writes) is not down for that: the detail `catalog` says "not checked" and the
  state follows `readyz` and the native connection. With a native connection, a native pool is
  connected first (it reconnects if it has to) and the indicator is down when that connection
  is closed.
* `oliviaDb`: up while the store directory exists and is writable (details: the directory, its
  free bytes).
* `oliviadb.client.requests`: a timer per request of the typed client, tagged `operation`
  (`read`, `write`, `txn`, `lookup`, `search`, `changes`) and `outcome` (`ok`, an HTTP
  status, or `error`).
* `oliviadb.dli.calls`: a timer per DL/I call, tagged `psb`, `pcb`, `function` and `status`
  (`blank` for a successful call); `oliviadb.dli.lock.waits` counts the waits for another
  program's lock.

They bind to the registry Spring Boot makes, or to the application's own `MeterRegistry` bean.

## Java 24 and later: native access

The in-process DL/I engine loads a native library. From JDK 24 the JVM warns about that
(`WARNING: java.lang.System::load has been called ... --enable-native-access`) unless native
access is enabled. Start the application with `--enable-native-access=ALL-UNNAMED`
(`JAVA_TOOL_OPTIONS` or the container's command), or, for an executable jar, put
`Enable-Native-Access: ALL-UNNAMED` in its manifest (with the Spring Boot Maven plugin:
`<manifestEntries>` of the repackage's archive). A manifest entry of a library jar such as the
starter's does not count: the JVM reads it from the jar that is run (`oliviadb-dli` carries the
entry in its own manifest, which therefore matters only when that jar is started).
