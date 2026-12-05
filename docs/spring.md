<!-- SPDX-License-Identifier: Apache-2.0 -->
# Spring Boot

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
| Timer `oliviadb.client.requests` | default, with a Micrometer registry | `management.metrics.enable.oliviadb.client=false` |
| Timer `oliviadb.dli.calls`, counter `oliviadb.dli.lock.waits` | default, with a Micrometer registry | `management.metrics.enable.oliviadb.dli=false` |

The health switches are Spring Boot's (`management.health.<key>.enabled`, [Spring Boot
reference, Actuator, Endpoints, "Disabling Auto-configured Health
Indicators"](https://docs.spring.io/spring-boot/reference/actuator/endpoints.html)) with the
keys `oliviadb-client` and `oliviadb`; the timer switches are Spring Boot's per-meter property
`management.metrics.enable.<prefix>` ([Actuator, Metrics, "Per-meter
Properties"](https://docs.spring.io/spring-boot/reference/actuator/metrics.html)).

## Add it to your build

Maven Central, the version of your OliviaDB release (Java 17 or later, Spring Boot 4.2):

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
  1 name:   string(40)
  2 credit: decimal(12,2)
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
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
(umask 077; openssl rand -hex 24 > api-key)
cat > config.json <<EOF2
{"listen": "127.0.0.1:8443", "native_listen": "127.0.0.1:7655", "dir": "data", "schema": "shop.olv",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key "$(cat api-key)")", "tenant": "shop",
               "principal": "app", "profiles": ["read", "memory"]}]}
EOF2
oliviadb-server --config config.json > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fsS --cacert server.pem https://localhost:8443/readyz > /dev/null; do sleep 0.2; done
```

### 2. Generate the typed classes

<!-- test: guide-spring/02-codegen.sh -->
```sh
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
from `AggregateRepository`; updates go through the template with the generated patch.

<!-- test: guide-spring/src/main/java/com/example/shop/Customers.java -->
```java
package com.example.shop;

import com.oliviadb.gen.shop.app.Customer;
import com.oliviadb.gen.shop.app.CustomerColl;
import com.oliviadb.gen.shop.app.CustomerPath;
import com.oliviadb.spring.client.AggregateRepository;
import com.oliviadb.spring.client.AggregateTemplate;
import java.math.BigDecimal;
import org.springframework.stereotype.Repository;

/** Customers of the shop schema: find, list and insert come from AggregateRepository. */
@Repository
public class Customers extends AggregateRepository<Customer, Customer.New, String, CustomerPath, CustomerColl> {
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

    /** The stock list is read lazily, in the unit of work that read the part: inside this method. */
    @Transactional(readOnly = true)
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
  oliviadb layouts list --store $store --lib src/main/resources/dli | awk 'NR > 1 {print "  " $3, $4, $5, $7, $8}'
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
| `oliviadb.client.url` | | The server's HTTPS base URI |
| `oliviadb.client.native-address` | | `host:port` of the native protocol listener (TLS) |
| `oliviadb.client.api-key` | | An API key (`Authorization: Token`) |
| `oliviadb.client.token` | | A bearer token (JWT) instead of an API key |
| `oliviadb.client.ca-file` | the JDK's roots | PEM file of the CA of the server's certificate |
| `oliviadb.client.server-name` | the address's host | The name the server's certificate must carry |
| `oliviadb.client.db-class` | `com.oliviadb.client.dsl.Db` | The generated `Db` class |
| `oliviadb.data-dir` | | The DL/I store directory (opened in process) |
| `oliviadb.library` | `classpath:dli/` | Where the DBD and PSB sources are |
| `oliviadb.runtime` | `EBCDIC` | The programs' encoding: `EBCDIC`, `ASCII_BE`, `ASCII_LE` |
| `oliviadb.sync` | `true` | Every commit durable when it returns |
| `oliviadb.online` | `false` | Online region semantics (ROLB backs out and goes on) |
| `oliviadb.randomizers.<DBD>` | | `OLVHASH1`: OliviaDB's own randomizing module for an HDAM database |
| `oliviadb.data.psb-prefix` | `OLVSD` | Names of the PSBs generated from the mapping (`OLVSDA`, `OLVSDG`) |
| `oliviadb.data.record-layouts` | `true` | Register each mapped class's layout on its first write |

## Transactions

* **One manager per side.** With only the typed client, `aggregateTransactionManager` is the
  application's transaction manager and a plain `@Transactional` uses it. With DL/I in process
  too, the DL/I manager (bean `transactionManager`) is the default: plain `@Transactional` and
  the Spring Data repositories use it, and the typed client's transactions are named,
  `@Transactional("aggregateTransactionManager")`.
* **What a transaction holds.** The template's writes inside the method are sent together at
  commit: all or none. A write of the template inside the other manager's transaction, or in a
  read-only one, is refused instead of being sent on its own. What one transaction may write is
  the profile's `txn scope` (one aggregate record unless it says `cross`).
* **Optimistic checks.** `AggregateTemplate.unchangedSince(path, version)` makes the commit
  depend on a node being as it was at `version` (from `getVersioned`).
* **DL/I.** Commit is the sync point; rollback ends the programs abnormally, so their updates
  are discarded. Read-only transactions run the read-only program (PROCOPT=G).

## Reads as of a version

`com.oliviadb.spring.client.AsOf` on a `long` parameter of a Spring bean's method: the
template's reads during the call are made at that commit version, the data as they were then.
Writes are not affected; a null `Long` reads the current data. The profile must say `as_of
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

## Health and metrics

* `oliviaDbClient`: up when the server's `GET /readyz` answers 200; with a native connection,
  down when that connection has closed.
* `oliviaDb`: up while the store directory exists and is writable (details: the directory, its
  free bytes).
* `oliviadb.client.requests`: a timer per request of the typed client, tagged `operation`
  (`read`, `write`, `txn`, `lookup`, `search`, `changes`) and `outcome` (`ok`, an HTTP
  status, or `error`).
* `oliviadb.dli.calls`: a timer per DL/I call, tagged `psb`, `pcb`, `function` and `status`
  (`blank` for a successful call); `oliviadb.dli.lock.waits` counts the waits for another
  program's lock.

They bind to the registry Spring Boot makes, or to the application's own `MeterRegistry` bean.
