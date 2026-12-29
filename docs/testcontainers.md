---
title: Testcontainers
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Testcontainers: a real server in a Java test

`com.olivia-db:oliviadb-testcontainers` is a [Testcontainers](https://java.testcontainers.org/) module:
`OliviaDbContainer` starts the server's image for your tests, with your schema and keys of its own.

## The basics

You give the container an image, your `.olv` schema and a key for each principal your test acts as. It
makes a certificate, starts `oliviadb-server` over TLS and hands you clients that trust it. The profiles of
the schema apply as they do in production, so a test sees what your service may and may not do.

The same calls exist in Python, JavaScript and Rust: [testing](testing.md). Without Docker the module runs
the server's binary as a process (`OliviaDbServer`, [below](#without-docker)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add an integration test with OliviaDbContainer for our schema: a key
    for the application's principal, one test that stores and reads a record, one that shows a request the
    profile does not grant is refused, and a fresh tenant per test so they do not see each other's data.
    ```

## Installation

Java 17 or later, Docker (or a compatible daemon) and an image of the server,
`ghcr.io/oliviadb/oliviadb:0.7.1`. The example's `pom.xml`:

<!-- test: guide-testcontainers/pom.xml -->
```xml
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>shop-tests</artifactId>
  <version>1.0</version>
  <properties>
    <maven.compiler.release>17</maven.compiler.release>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
    <oliviadb.version>0.7.1</oliviadb.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-testcontainers</artifactId>
      <version>${oliviadb.version}</version>
      <scope>test</scope>
    </dependency>
    <dependency>
      <groupId>org.junit.jupiter</groupId>
      <artifactId>junit-jupiter</artifactId>
      <version>6.1.3</version>
      <scope>test</scope>
    </dependency>
  </dependencies>
  <build>
    <plugins>
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-surefire-plugin</artifactId>
        <version>3.6.1</version>
      </plugin>
    </plugins>
  </build>
</project>
```

## A complete example

`src/test/resources/shop.olv`:

<!-- test: guide-testcontainers/src/test/resources/shop.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  1 name: string(80)
}

profile app for service "app" {
  get    Customer/{id}
  insert Customer
}
```

`src/test/java/demo/ShopTest.java`:

<!-- test: guide-testcontainers/src/test/java/demo/ShopTest.java -->
```java
package demo;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.OliviaDbException;
import com.oliviadb.testcontainers.OliviaDbContainer;
import java.nio.file.Path;
import java.util.Map;
import org.junit.jupiter.api.AfterAll;
import org.junit.jupiter.api.BeforeAll;
import org.junit.jupiter.api.Test;

class ShopTest {
    static final OliviaDbContainer DB = new OliviaDbContainer("ghcr.io/oliviadb/oliviadb:0.7.1")
            .withSchema(Path.of("src/test/resources/shop.olv"))
            .withKey("app", Map.of()) // principal, attributes
            .ephemeral(); // nothing is synced to disk: faster, and thrown away with the container

    @BeforeAll
    static void start() {
        DB.start();
    }

    @AfterAll
    static void stop() {
        DB.stop();
    }

    static void addAnn(OliviaDbClient client) {
        client.request("POST", "/v1/aggregates/Customer/C1", Map.of("fields", Map.of("name", "Ann")));
    }

    static String nameOfC1(OliviaDbClient client) {
        return client.request("GET", "/v1/aggregates/Customer/C1", null).get("fields").get("name").asText();
    }

    @Test
    void aCustomerIsStoredAndReadBack() {
        OliviaDbClient app = DB.http("app");
        addAnn(app);
        assertEquals("Ann", nameOfC1(app));
    }

    @Test
    void theProfileDoesNotGrantDeleting() {
        var app = DB.freshTenant("app").http();
        addAnn(app);
        assertThrows(OliviaDbException.ForbiddenException.class,
                () -> app.request("DELETE", "/v1/aggregates/Customer/C1", null));
    }

    @Test
    void anotherTenantSeesNothing() {
        var one = DB.freshTenant("app").http();
        var two = DB.freshTenant("app").http();
        addAnn(one);
        assertThrows(OliviaDbException.NotFoundException.class, () -> nameOfC1(two));
    }
}
```

Run the tests:

<!-- test: guide-testcontainers/01-test.sh -->
```sh
mvn -B -q test
```

One container serves the class. `freshTenant` gives a test its own empty data without starting another
one: it mints a short-lived token for a new tenant, signed with a key the container generated for this run.

## Every option

| Call, before `start()` | Meaning |
| --- | --- |
| `new OliviaDbContainer(image)` | The server's image |
| `withSchema(path)` | The `.olv` file the server enforces |
| `withKey(principal, attributes)` | A random key with the scopes `read` and `write` |
| `withKey(tenant, principal, attributes, scopes)` | The same for another tenant, or with the `admin` scope |
| `withTenant(name)` | The tenant of the keys added after it; default `test` |
| `withDefaultPrincipal(name)` | The key Spring Boot's `@ServiceConnection` uses; default the first |
| `withFreshTenantConnection(principal)` | `@ServiceConnection` gets a fresh tenant ([Spring Boot](spring.md)) |
| `withJwtAttrClaims(names)` | More attribute claims the test tokens carry to row rules |
| `withPorts(http, native)`, `withPortRange(from, to)` | Host ports; default free ports of 20000-29999 |
| `withName(name)` | The Docker container's name |
| `ephemeral()` | A temporary store that is not synced to disk; data does not survive a restart |

| Call, on a running container | Gives |
| --- | --- |
| `http(principal)`, `connect(principal)` | An HTTP client; a native-protocol client (close it) |
| `key(principal)`, `defaultKey()`, `defaultPrincipal()` | The keys |
| `httpUri()`, `nativeHost()`, `nativePort()`, `caFile()` | For your own client |
| `freshTenant(principal)`, `tenant(id, principal, attributes, profiles)` | A `TenantSession` with `http()`, `connect()`, `loadNdjson(..)` |
| `loadNdjson(principal, fixture)` | Seeds records, one JSON operation a line |
| `restartWith(path)` | A new schema on the same data, ports and keys; fails with the server's message if refused |
| `cli(args)` | Runs `oliviadb` in the container; the exit code and both outputs |

## Without Docker

`OliviaDbServer` of the same module runs an `oliviadb-server` binary as a process in its ephemeral mode.
It needs `openssl` on the `PATH`:

```java
try (OliviaDbServer server = OliviaDbServer.builder()
        .binary(Path.of("/opt/oliviadb/oliviadb-server")) // or OLIVIADB_SERVER_BIN
        .schema(Path.of("src/test/resources/shop.olv"))
        .principal("app")
        .start()) {
    OliviaDbClient app = server.http();
}
```

It has one tenant and one principal. `builder()` also takes `name`, `ports(from, to)`, `scopes` and
`readyTimeout`.

## Errors

| You see | What happened | What to do |
| --- | --- | --- |
| `Could not find a valid Docker environment` | No Docker, or Testcontainers does not find it | Start Docker; set `DOCKER_HOST` if its socket is elsewhere |
| The start fails with the server's log lines | The schema or a key was refused | Read the message; `oliviadb schema check` finds schema errors without a container |
| `ForbiddenException` | The profile does not grant the request | Grant it, or the test found what it should |
| A port or name is taken | `withPorts` or `withName` names one in use | Leave them to the defaults |

## Limits

* Keys belong to the server's configuration: give them before `start()`.
* One container is one server: no cluster.
* The module is built on Testcontainers 2.

## Supported versions

| | Version |
| --- | --- |
| Testcontainers | 2.0.5 |
| Java | 17 or later |
| Server image | `ghcr.io/oliviadb/oliviadb:0.7.1` (the example) |

## Where the switches are

* **In your test.** Nothing is switched on in a server you run elsewhere; the container has its own
  configuration, so the image's `OLIVIADB_*` variables do not apply.
* **Access.** The keys you add and the schema's profiles.

Source: [`oliviadb-testcontainers`](https://github.com/OliviaDB/oliviadb-java/tree/main/oliviadb-testcontainers).
