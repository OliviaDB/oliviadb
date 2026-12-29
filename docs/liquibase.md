---
title: Liquibase
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Liquibase: schema versions and data backfills

`oliviadb-liquibase` is a [Liquibase](https://docs.liquibase.com/) extension whose target is OliviaDB: a
changelog deploys versions of your `.olv` schema and copies data between fields, each changeset once.

## The basics

An OliviaDB schema is one `.olv` file with a version. A change to it is deployed by giving the server the new
file, and data that must move to a new field is copied by a backfill. Liquibase keeps track of which of these
changesets have run.

| Change type | What it does |
| --- | --- |
| `deploySchema` | Checks the file, plans it against the version deployed last, refuses a breaking change, writes the server's schema file |
| `backfillField` | Copies one field into another, each record in one transaction; a stopped run continues |

The changelog's lock and history are kept in OliviaDB, so no other database is needed. There are no SQL
changelogs for OliviaDB and no rollback: you write a new changeset. To keep Flyway instead, see
[Flyway](flyway.md).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add a Liquibase changelog for our schema: one deploySchema changeset per
    version of the .olv file in src/main/resources/schemas and a backfillField for the field that moved.
    Run the schema context, restart the server, then run the data context. Say which change was refused, if any.
    ```

## Installation

Java 17 or later, Liquibase 5.0.5 (or 4.33.0, see [supported versions](#supported-versions)), and the
`oliviadb` and `oliviadb-server` binaries on your `PATH` ([run the server](run.md)). `deploySchema` calls
`oliviadb` to check and plan a schema, so it must be installed where Liquibase runs. The example runs
Liquibase's own command line from Maven; its `pom.xml`:

<!-- test: guide-liquibase/pom.xml -->
```xml
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>changelog</artifactId>
  <version>1.0</version>
  <properties>
    <maven.compiler.release>17</maven.compiler.release>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
    <liquibase.version>5.0.5</liquibase.version>
    <oliviadb.version>0.7.1</oliviadb.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-liquibase</artifactId>
      <version>${oliviadb.version}</version>
    </dependency>
    <dependency>
      <groupId>org.liquibase</groupId>
      <artifactId>liquibase-core</artifactId>
      <version>${liquibase.version}</version>
    </dependency>
    <!-- Liquibase's command line needs picocli, which liquibase-core declares optional. -->
    <dependency>
      <groupId>info.picocli</groupId>
      <artifactId>picocli</artifactId>
      <version>4.7.7</version>
    </dependency>
  </dependencies>
  <build>
    <plugins>
      <plugin>
        <groupId>org.codehaus.mojo</groupId>
        <artifactId>exec-maven-plugin</artifactId>
        <version>3.6.3</version>
        <configuration>
          <mainClass>liquibase.integration.commandline.LiquibaseCommandLine</mainClass>
        </configuration>
      </plugin>
    </plugins>
  </build>
</project>
```

## A complete example

A bank's customers: the first schema, a second field, and a copy of the old field into it.

`src/main/resources/schemas/bank-v1.olv`:

<!-- test: guide-liquibase/src/main/resources/schemas/bank-v1.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  1 name: string(80)
}
```

`src/main/resources/schemas/bank-v2.olv`:

<!-- test: guide-liquibase/src/main/resources/schemas/bank-v2.olv -->
```text
schema bank version 2

aggregate Customer {
  key id: string(12)
  1 name:      string(80)
  2 full_name: string(80) optional
}
```

`src/main/resources/schemas/bank-v3.olv`, a change the last step shows being refused:

<!-- test: guide-liquibase/src/main/resources/schemas/bank-v3.olv -->
```text
schema bank version 3

aggregate Customer {
  key id: string(12)
  1 name:      int64
  2 full_name: string(80) optional
}
```

`src/main/resources/changelog.yaml`. The schema changesets and the backfill have different contexts,
because the server is restarted between them:

<!-- test: guide-liquibase/src/main/resources/changelog.yaml -->
```yaml
databaseChangeLog:
  - changeSet:
      id: 1-bank-schema
      author: demo
      context: schema
      changes:
        - deploySchema:
            path: schemas/bank-v1.olv
  - changeSet:
      id: 2-add-full-name
      author: demo
      context: schema
      changes:
        - deploySchema:
            path: schemas/bank-v2.olv
  - changeSet:
      id: 3-copy-name
      author: demo
      context: data
      changes:
        - backfillField:
            type: Customer
            from: name
            to: full_name
```

`liquibase.properties`, which the command line reads from the directory it runs in:

<!-- test: guide-liquibase/liquibase.properties -->
```properties
changeLogFile=changelog.yaml
searchPath=src/main/resources
url=oliviadb:http://127.0.0.1:8443?schemaFile=bank.olv
```

The URL is `oliviadb:` and the server's address; `schemaFile` is the file the server reads, which
`deploySchema` replaces. The API key comes from `OLIVIADB_API_KEY` or `--password`. Away from your own
machine use `https` and, for a private certificate authority, `caFile` (see [the URL](#the-url)).

Start a development server on version 1 and write two customers:

<!-- test: guide-liquibase/01-server.sh -->
```sh
cp src/main/resources/schemas/bank-v1.olv bank.olv
oliviadb dev bank.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
for c in "C1 Ann Smith" "C2 Bo Chen"; do
  curl -fsS -o /dev/null -H "Authorization: Token $(cat oliviadb-dev/api-key)" -H 'Content-Type: application/json' \
    "http://127.0.0.1:8443/v1/aggregates/Customer/${c%% *}" -d "{\"fields\":{\"name\":\"${c#* }\"}}"
done
```

Run the schema changesets, then **restart the server on the new file**: a running server keeps the schema it
was started with, and no call replaces it.

<!-- test: guide-liquibase/02-schema.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
mvn -B -q compile exec:java -Dexec.args="update --contexts=schema"
# Restart the server on it: a running server keeps the schema it was started with.
kill $(cat oliviadb.pid)
while kill -0 $(cat oliviadb.pid) 2>/dev/null; do sleep 0.2; done
oliviadb dev bank.olv --port 8443 >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

Then the backfill. A second `update` has nothing to run:

<!-- test: guide-liquibase/03-backfill.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
mvn -B -q compile exec:java -Dexec.args="update --contexts=data" 2>&1 | grep -E '^(Run|Previously run):'
mvn -B -q compile exec:java -Dexec.args="update --contexts=schema,data" 2>&1 | grep -E '^(Run|Previously run):'
for c in C1 C2; do
  curl -fsS -H "Authorization: Token $OLIVIADB_API_KEY" "http://127.0.0.1:8443/v1/aggregates/Customer/$c" |
    python3 -c 'import json, sys; print(json.dumps(json.load(sys.stdin)["fields"], sort_keys=True))'
done
```

<!-- test: guide-liquibase/03-backfill.out -->
```text
Run:                          1
Previously run:               2
Run:                          0
Previously run:               3
{"full_name": "Ann Smith", "name": "Ann Smith"}
{"full_name": "Bo Chen", "name": "Bo Chen"}
```

And a breaking change, in a second changelog that goes on from the first:

<!-- test: guide-liquibase/src/main/resources/changelog-breaking.yaml -->
```yaml
databaseChangeLog:
  - include:
      file: changelog.yaml
  - changeSet:
      id: 4-number-name
      author: demo
      context: schema
      changes:
        - deploySchema:
            path: schemas/bank-v3.olv
```

<!-- test: guide-liquibase/04-refused.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
# Version 3 turns a text field into a number: a breaking change.
mvn -B -q compile exec:java -Dexec.args="update --changelog-file=changelog-breaking.yaml --contexts=schema" 2>&1 |
  grep -o 'Refusing incompatible OliviaDB schema change (set allowBreaking=true to override)' | head -1
grep -c 'string(80)' bank.olv   # the server's schema file is unchanged
```

<!-- test: guide-liquibase/04-refused.out -->
```text
Refusing incompatible OliviaDB schema change (set allowBreaking=true to override)
2
```

The schema file and the recorded version stay as they were. [Schema evolution](schema-language.md) says
which changes are breaking. Removing a field is not one: its stored values stay.

## The URL

| Query parameter | Instead of it | Meaning |
| --- | --- | --- |
| `apiKey` | `--password`, `OLIVIADB_KEY` or `OLIVIADB_API_KEY` | The API key, or an OAuth token when the user name is `token` or `bearer`. Keep it out of the URL |
| `caFile` | `OLIVIADB_CA_FILE` | The server's certificate or your authority's, when the JVM does not trust it |
| `schemaFile` | `OLIVIADB_SCHEMA_FILE` | The server's schema file, replaced when a plan is accepted |
| `store` | `OLIVIADB_STORE` | A local store directory, applied with `oliviadb schema apply --store` |
| `cli` | `OLIVIADB_CLI` | The `oliviadb` binary; default `oliviadb` on the `PATH` |
| `namespace` | | Where the lock and history are kept in agent state; default `liquibase` |

The key needs the `read` and `write` scopes, and the grants to list and update the records a backfill copies.

## Change types

`deploySchema`:

| Attribute | Default | Meaning |
| --- | --- | --- |
| `path` or `schema` | one is required | The `.olv` file, or its text |
| `relativeToChangelogFile` | `false` | Resolve `path` from the changelog's directory |
| `allowBreaking` | `false` | Deploy a plan that reports a breaking change |
| `checkProfiles` | `false` | Also run `oliviadb profile check` |

`backfillField`:

| Attribute | Default | Meaning |
| --- | --- | --- |
| `type`, `from`, `to` | required | The type (`Customer`, or `Customer/Account`) and the two fields |
| `onlyDefault` | `false` | Write only records whose `to` still holds its type's default |
| `stepName` | the changeset's `id` | Names the saved progress; keep it unique and do not change it |
| `pageSize` | `100` | Records per page, up to 1000 |
| `concurrency` | `1` | Records of a page copied at once, up to 64 |
| `maxContentionRetries` | `8` | Retries of a record another writer changed |
| `dryRun` | `false` | Count without writing |

## Errors

| You see | What happened | What to do |
| --- | --- | --- |
| `Refusing incompatible OliviaDB schema change` | The plan has a breaking change | Add a new field and backfill it, or allow the change with a new, reviewed changeset |
| `no field '...' (deploy the schema that adds it first ...)` | A backfill ran before the server was restarted on the new file | Restart, then `update` again |
| `Waiting for changelog lock` | Another run holds it, or one died holding it | The lock does not expire: `listLocks` says who, `releaseLocks` clears it |
| `oliviadb schema check failed` | The `.olv` file is not valid | Fix the file |
| `Failed to execute oliviadb CLI` | `oliviadb` is not on the `PATH` | Install it, or set `cli` in the URL |

## Limits

* A running server keeps its schema: a deploy takes effect at its next start.
* No rollback: a deployed schema and a copied field are not undone. Write a new changeset.
* A backfill that stopped continues from its saved page when the changeset runs again.

## Supported versions

| | Version |
| --- | --- |
| Liquibase (`liquibase-core`) | 5.0.5 (recommended) and 4.33.0, both tested |
| Java | 17 or later |

Liquibase up to and including 5.0.4, the 4.x line too, is in the affected range of the advisory
[GHSA-gwgq-2w5j-4vrf](https://github.com/liquibase/liquibase/security/advisories/GHSA-gwgq-2w5j-4vrf),
"Class instantiation from the value!{type} notation in changelog and snapshot files". It matters when you run
changelogs or snapshots that you did not write or review. Liquibase 4.x is under the Apache License 2.0; from
5.0 on, Liquibase Community is under the
[Functional Source License](https://www.liquibase.com/blog/liquibase-community-for-the-future-fsl). You bring
Liquibase: the extension depends on it as `provided`.

## Where the switches are

* **In your build or pipeline.** Changesets run when you run `update`; nothing in the server is switched on
  for them. `--contexts` picks which.
* **Breaking changes** are off unless a changeset allows them.
* **Access.** The key's scopes and grants.

Source: [`oliviadb-liquibase`](https://github.com/OliviaDB/oliviadb-java/tree/main/oliviadb-liquibase).
