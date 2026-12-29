---
title: Flyway
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Flyway: schema versions and data backfills

`oliviadb-flyway` runs OliviaDB schema deploys and data backfills as
[Flyway](https://documentation.red-gate.com/fd) Java migrations, in order, once each.

## The basics

An OliviaDB schema is one `.olv` file with a version. A change to it is deployed by giving the server the new
file, and data that must move to a new field is copied by a backfill. Flyway keeps track of which of these
steps have run.

| Step | Migration | What it does |
| --- | --- | --- |
| A new version of the schema | `DeploySchemaMigration` | Checks it, plans it against the version deployed last, refuses a breaking change, writes the schema file |
| Copy a field's values | `BackfillMigration` | Copies field by field, each record in one transaction; a stopped run continues |

There are no SQL migrations for OliviaDB, and no undo: you write a new version. Flyway keeps its history table
in a JDBC database, your application's own or a small one such as H2; the deployed schema and the backfill's
progress are kept in OliviaDB. To keep the history in OliviaDB too, use
[Liquibase](liquibase.md).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add Flyway migrations for our schema: one DeploySchemaMigration per
    version of the .olv file in src/main/resources/schemas and a BackfillMigration for the field that moved.
    Say which change the plan reported as breaking, if any.
    ```

## Installation

Java 17 or later, Flyway 11.20.3 (the version the module is built and tested with), and the `oliviadb` and
`oliviadb-server` binaries on your `PATH` ([run the server](run.md)). The migrations call `oliviadb` to check
and plan a schema, so it must be installed where they run. The example's `pom.xml`:

<!-- test: guide-flyway/pom.xml -->
```xml
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>migrations</artifactId>
  <version>1.0</version>
  <properties>
    <maven.compiler.release>17</maven.compiler.release>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
    <flyway.version>11.20.3</flyway.version>
    <oliviadb.version>0.7.1</oliviadb.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-flyway</artifactId>
      <version>${oliviadb.version}</version>
    </dependency>
    <dependency>
      <groupId>org.flywaydb</groupId>
      <artifactId>flyway-core</artifactId>
      <version>${flyway.version}</version>
    </dependency>
    <!-- Flyway keeps its history in a JDBC database: here a file of H2. -->
    <dependency>
      <groupId>com.h2database</groupId>
      <artifactId>h2</artifactId>
      <version>2.3.232</version>
    </dependency>
  </dependencies>
  <build>
    <plugins>
      <plugin>
        <groupId>org.codehaus.mojo</groupId>
        <artifactId>exec-maven-plugin</artifactId>
        <version>3.6.3</version>
      </plugin>
    </plugins>
  </build>
</project>
```

If your scanner reports the older Jackson that `flyway-core` asks for, import
`com.fasterxml.jackson:jackson-bom` 2.23.0 in `dependencyManagement`.

## A complete example

Three versions of a bank's customers: the first schema, a second field, and a copy of the old field into it.

`src/main/resources/schemas/bank-v1.olv`:

<!-- test: guide-flyway/src/main/resources/schemas/bank-v1.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  1 name: string(80)
}
```

`src/main/resources/schemas/bank-v2.olv`:

<!-- test: guide-flyway/src/main/resources/schemas/bank-v2.olv -->
```text
schema bank version 2

aggregate Customer {
  key id: string(12)
  1 name:      string(80)
  2 full_name: string(80) optional
}
```

`src/main/resources/schemas/bank-v3.olv`, a change the last step shows being refused:

<!-- test: guide-flyway/src/main/resources/schemas/bank-v3.olv -->
```text
schema bank version 3

aggregate Customer {
  key id: string(12)
  1 name:      int64
  2 full_name: string(80) optional
}
```

`src/main/java/demo/Db.java`, the client:

<!-- test: guide-flyway/src/main/java/demo/Db.java -->
```java
package demo;

import com.oliviadb.client.OliviaDbClient;
import java.net.URI;
import java.nio.file.Path;

final class Db {
    static OliviaDbClient connect() {
        var builder = OliviaDbClient.builder(
                        URI.create(System.getenv().getOrDefault("OLIVIADB_URL", "http://127.0.0.1:8443")))
                .apiKey(System.getenv("OLIVIADB_API_KEY"));
        String ca = System.getenv("OLIVIADB_CA_FILE"); // for a private certificate authority
        if (ca != null) {
            builder.caFile(Path.of(ca));
        }
        return builder.build();
    }
}
```

`src/main/java/demo/Customers.java`, the application's data:

<!-- test: guide-flyway/src/main/java/demo/Customers.java -->
```java
package demo;

import java.util.Map;

/** The application's data: two customers written under version 1 of the schema, and read back. */
public class Customers {
    public static void main(String[] args) {
        try (var db = Db.connect()) {
            if (args[0].equals("add")) {
                db.request("POST", "/v1/aggregates/Customer/C1", Map.of("fields", Map.of("name", "Ann Smith")));
                db.request("POST", "/v1/aggregates/Customer/C2", Map.of("fields", Map.of("name", "Bo Chen")));
            }
            for (String id : new String[] {"C1", "C2"}) {
                System.out.println(db.request("GET", "/v1/aggregates/Customer/" + id, null).get("fields"));
            }
        }
    }
}
```

`src/main/java/demo/Migrate.java`, the migrations. With the argument `repair` it repairs Flyway's history after a
failed migration; keep the same migrations registered when you do, or Flyway marks the others as deleted.

<!-- test: guide-flyway/src/main/java/demo/Migrate.java -->
```java
package demo;

import com.oliviadb.flyway.BackfillMigration;
import com.oliviadb.flyway.DeploySchemaMigration;
import com.oliviadb.flyway.OliviaDbMigrations;
import com.oliviadb.liquibase.CliSchemaDeployer;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import org.flywaydb.core.Flyway;
import org.flywaydb.core.api.FlywayException;
import org.flywaydb.core.api.MigrationVersion;
import org.flywaydb.core.api.migration.JavaMigration;

public class Migrate {
    public static void main(String[] args) {
        try (var db = Db.connect()) {
            // Plans and checks each schema with the `oliviadb` binary, then writes the server's schema file.
            var deployer = CliSchemaDeployer.builder().schemaFile(Path.of("bank.olv")).build();
            var olivia = new OliviaDbMigrations(db, deployer);

            var migrations = new ArrayList<JavaMigration>(List.of(
                    DeploySchemaMigration.fromResource("1", "bank schema", olivia, "/schemas/bank-v1.olv"),
                    DeploySchemaMigration.fromResource("2", "add full name", olivia, "/schemas/bank-v2.olv"),
                    new BackfillMigration("3", "copy name", olivia, "copy-name", "Customer", "name", "full_name", false)));
            if (args.length > 0 && args[0].equals("4")) { // the next change, for the last step below
                migrations.add(DeploySchemaMigration.fromResource("4", "number name", olivia, "/schemas/bank-v3.olv"));
            }

            var flyway = Flyway.configure()
                    .dataSource("jdbc:h2:./flyway-history", "sa", "")
                    .locations("classpath:no-such-location") // no SQL migrations
                    .javaMigrations(migrations.toArray(JavaMigration[]::new))
                    .target(args.length > 0 && !args[0].equals("repair")
                            ? MigrationVersion.fromVersion(args[0])
                            : MigrationVersion.LATEST)
                    .load();

            if (args.length > 0 && args[0].equals("repair")) { // after a failed migration
                flyway.repair();
                return;
            }

            try {
                System.out.println("migrations run: " + flyway.migrate().migrationsExecuted);
            } catch (FlywayException e) {
                Throwable cause = e;
                while (cause.getCause() != null) {
                    cause = cause.getCause();
                }
                System.out.println("refused: " + cause.getMessage());
            }
        }
    }
}
```

Start a development server on version 1 and write two customers:

<!-- test: guide-flyway/01-server.sh -->
```sh
cp src/main/resources/schemas/bank-v1.olv bank.olv
oliviadb dev bank.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
mvn -B -q compile
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
mvn -B -q compile exec:java -Dexec.mainClass=demo.Customers -Dexec.args=add
```

Run the schema versions, then **restart the server on the new file**: a running server keeps the schema it was
started with, and no call replaces it.

<!-- test: guide-flyway/02-schema.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
# Versions 1 and 2: the schema. The deployer writes the new schema to bank.olv.
mvn -B -q compile exec:java -Dexec.mainClass=demo.Migrate -Dexec.args=2
# Restart the server on it: a running server keeps the schema it was started with.
kill $(cat oliviadb.pid)
while kill -0 $(cat oliviadb.pid) 2>/dev/null; do sleep 0.2; done
oliviadb dev bank.olv --port 8443 >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-flyway/02-schema.out -->
```text
migrations run: 2
```

Now the backfill:

<!-- test: guide-flyway/03-backfill.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
# Version 3: copy the data. A second run has nothing to do.
mvn -B -q compile exec:java -Dexec.mainClass=demo.Migrate
mvn -B -q compile exec:java -Dexec.mainClass=demo.Migrate
mvn -B -q compile exec:java -Dexec.mainClass=demo.Customers -Dexec.args=show
```

<!-- test: guide-flyway/03-backfill.out -->
```text
migrations run: 1
migrations run: 0
{"full_name":"Ann Smith","name":"Ann Smith"}
{"full_name":"Bo Chen","name":"Bo Chen"}
```

And a breaking change:

<!-- test: guide-flyway/04-refused.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
# Version 4 turns a text field into a number: a breaking change.
mvn -B -q compile exec:java -Dexec.mainClass=demo.Migrate -Dexec.args=4
grep 'name:' bank.olv   # the server's schema file is unchanged
```

<!-- test: guide-flyway/04-refused.out -->
```text
refused: Refusing incompatible OliviaDB schema change (set allowBreaking=true to override): field Customer.name: type change string(80) -> int64 is not allowed (only an enum gains members); add a new field with a new number and copy the values (number 1)
  1 name:      string(80)
  2 full_name: string(80) optional
```

The schema file and the recorded version stay as they were. [Schema evolution](schema-language.md) says which changes are breaking. Removing a field is not one: its stored
values stay.

## Every option

`new OliviaDbMigrations(client, deployer)` records the deployed schema in OliviaDB
(namespace `["flyway", "schema"]`, key `current`). A third argument, a `BaselineStore`, keeps it elsewhere.

`CliSchemaDeployer.builder()`, from `oliviadb-liquibase` (a dependency of this module):

| Option | Meaning |
| --- | --- |
| `schemaFile(path)` | The server's schema file, replaced when the plan is accepted |
| `storeDir(path)` | A local store directory, applied with `oliviadb schema apply --store` |
| `afterDeploy(hook)` | Called with the deployed file: restart the server here to migrate in one run |
| `cliBinary(name)` | The `oliviadb` binary; default `oliviadb` on the `PATH` |
| `cliRunner(runner)` | Your own way to run it, for example in a container |

One of `schemaFile`, `storeDir` or `afterDeploy` is required.

`DeploySchemaMigration`:

| Call | Meaning |
| --- | --- |
| `fromResource(version, description, migrations, resource)` | The schema from the class path; breaking changes refused |
| `.allowingBreaking(version, description)` | The same schema as a new migration that allows them |
| `new DeploySchemaMigration(version, description, migrations, text, source, allowBreaking, checkProfiles)` | The schema as text; `source` is a note kept with the record; `checkProfiles` also runs `oliviadb profile check` |

`new BackfillMigration(version, description, migrations, stepName, type, from, to, onlyDefault)` copies `from`
to `to` in every record of `type` (`Customer`, or `Customer/Account`). `stepName` names the saved progress;
keep it unique and do not change it. With `onlyDefault`, only records whose `to` still holds its type's default
are written.

The client's key needs the `read` and `write` scopes, and the grants to list and update the records a backfill
copies.

## Errors

A migration that fails stops `migrate()` with a `FlywayException`; the cause says why.

| You see | What happened | What to do |
| --- | --- | --- |
| `Refusing incompatible OliviaDB schema change` | The plan has a breaking change | Add a new field and backfill it, or allow the change with a new, reviewed migration |
| `no field '...' (deploy the schema that adds it first ...)` | A backfill ran before the server was restarted on the new file | Restart, run `repair`, then `migrate`: `Migrate repair` and `Migrate` in the example |
| `Validate failed: Migrations have failed validation` | A migration failed earlier, or a schema or backfill was edited after it ran | After a failed run, `repair()` with the same migrations registered; put an edited one back and write a new version |
| `oliviadb schema check failed` | The `.olv` file is not valid | Fix the file |
| `Failed to execute oliviadb CLI` | `oliviadb` is not on the `PATH` | Install it, or set `cliBinary` |

## Limits

* A running server keeps its schema: a deploy takes effect at its next start.
* A backfill copies records in pages of 100, one at a time. For other settings use
  [`oliviadb migrate`](migrations.md) or the Liquibase change `backfillField`.
* The record of the deployed schema is private to the principal of the key: run all migrations with one key's
  principal.
* Flyway's history and OliviaDB do not share a transaction.

## Supported versions

| | Version |
| --- | --- |
| Flyway (`flyway-core`, Community) | 11.20.3 |
| Java | 17 or later |
| OliviaDB | 0.7.0 or later |

## Where the switches are

* **In your application or build.** The migrations run when you call `migrate()`; nothing in the server is
  switched on for them. `.target(version)` stops at a version.
* **Breaking changes** are off unless a migration allows them.
* **Access.** The key's scopes and grants.

Source: [`oliviadb-flyway`](https://github.com/OliviaDB/oliviadb-java/tree/main/oliviadb-flyway).
