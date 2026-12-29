---
title: Maven plugin
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Maven plugin: the schema from your classes, in the build

`com.olivia-db:oliviadb-maven-plugin` writes the `.olv` schema of your annotated classes during the build,
and fails the build on a change that would break the deployed schema.

## The basics

You declare your model in Java ([your classes as the database](sdk2/java/model.md)). The goal
`oliviadb:schema` reads the compiled classes and writes the schema file. Given the schema that is deployed,
it also runs `oliviadb schema plan` and stops the build when the change is refused. It deploys nothing to
production: you commit the file and deploy it in your own step.

To generate Java record classes for DL/I segments, use `oliviadb-codegen-maven-plugin`
([segment records](dli-codegen-java.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, bind the OliviaDB Maven plugin's schema goal in our build, check the
    emitted .olv against schema/deployed.olv, and show what the plan refuses if we change the type of a field.
    ```

## Installation

Java 17 or later and Maven. The plan needs the `oliviadb` command on your `PATH` (or `OLIVIADB_CLI`);
writing the schema alone does not. The example's `pom.xml`:

<!-- test: guide-maven-plugin/pom.xml -->
```xml
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>shop</artifactId>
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
  </dependencies>
  <build>
    <plugins>
      <plugin>
        <groupId>com.olivia-db</groupId>
        <artifactId>oliviadb-maven-plugin</artifactId>
        <version>${oliviadb.version}</version>
        <executions>
          <execution>
            <goals>
              <goal>schema</goal>
            </goals>
          </execution>
        </executions>
        <configuration>
          <schemaName>shop</schemaName>
          <schemaVersion>${schema.version}</schemaVersion>
          <classes>
            <class>demo.Customer</class>
          </classes>
          <outputFile>${project.basedir}/schema/shop.olv</outputFile>
        </configuration>
      </plugin>
    </plugins>
  </build>
  <profiles>
    <profile>
      <id>version-1</id>
      <activation>
        <property>
          <name>!schema.version</name>
        </property>
      </activation>
      <properties>
        <schema.version>1</schema.version>
      </properties>
    </profile>
  </profiles>
</project>
```

The goal is bound to the phase `process-classes`, after compilation, so `mvn process-classes`, `package` and `verify` run it. The `version-1` profile only gives
`schema.version` a default that `-Dschema.version=2` replaces; in your project, write the number.

## A complete example

`src/main/java/demo/Customer.java`:

<!-- test: guide-maven-plugin/src/main/java/demo/Customer.java -->
```java
package demo;

import com.oliviadb.client.schema.Aggregate;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Key;
import com.oliviadb.client.schema.Profile;

@Aggregate(name = "Customer")
@Profile(name = "app", service = "app", grants = {"get Customer/{id}", "insert Customer"})
public class Customer {
    @Key(type = "string(12)")
    String id;

    @Field(type = "string(80)")
    String name;
}
```

Build, and keep what was written as the deployed schema:

<!-- test: guide-maven-plugin/01-emit.sh -->
```sh
mvn -B -q process-classes
cp schema/shop.olv schema/deployed.olv
grep -c 'string(80)' schema/shop.olv
```

<!-- test: guide-maven-plugin/01-emit.out -->
```text
1
```

Now add a field. The plan accepts it:

<!-- test: guide-maven-plugin/02-add.sh -->
```sh
perl -pi -e 's/^    String name;/    String name;\n\n    \@Field(type = "string(120)")\n    java.util.Optional<String> email;/' src/main/java/demo/Customer.java
mvn -B -q process-classes -Dschema.version=2 -Doliviadb.deployed=schema/deployed.olv
grep -c 'email' schema/shop.olv
```

<!-- test: guide-maven-plugin/02-add.out -->
```text
1
```

And change a field's type, which would break what is stored. The build fails:

<!-- test: guide-maven-plugin/03-refused.sh -->
```sh
perl -pi -e 's/string\(80\)/string(20)/' src/main/java/demo/Customer.java
mvn -B -q process-classes -Dschema.version=2 -Doliviadb.deployed=schema/deployed.olv > build.log 2>&1 || echo "build failed"
grep -c 'oliviadb schema plan refused the change' build.log
```

<!-- test: guide-maven-plugin/03-refused.out -->
```text
build failed
1
```

The message names the field and what to do instead: add a new field and copy the values
([schema evolution](schema-language.md)).

## Every option

| Parameter | Property | Default | Meaning |
| --- | --- | --- | --- |
| `schemaName` | `oliviadb.schemaName` | required | The schema's name |
| `schemaVersion` | `oliviadb.schemaVersion` | required | Its version; each deployed one takes a higher number |
| `classes` | | required | The annotated classes |
| `outputFile` | `oliviadb.outputFile` | `target/oliviadb/NAME.olv` | Where the schema is written |
| `deployed` | `oliviadb.deployed` | none | A deployed schema file or store to plan against |
| `oliviadb` | `oliviadb.cli` | `OLIVIADB_CLI`, else `oliviadb` on the `PATH` | The command that plans |
| `devDeployTarget` | `oliviadb.devDeployTarget` | none | Development only: the file a development server reads |
| `devAutoDeploy` | `oliviadb.devAutoDeploy` | `false` | Development only: write `devDeployTarget` when the plan accepts |
| `skip` | `oliviadb.skip` | `false` | Do nothing |

## Errors

| You see | What happened | What to do |
| --- | --- | --- |
| `class ... is not on the project's compile classpath` | The goal ran before compilation | `mvn compile oliviadb:schema`, or bind it as in the example |
| `oliviadb schema plan refused the change (exit code 3)` | A breaking change | Add a new field and copy the values |
| `oliviadb schema: ... oliviadb` (cannot run) | The command is not installed | Install it, or set `oliviadb.cli` |
| `devDeployTarget is set but oliviadb.devAutoDeploy is not true` | Only one of the two switches is set | Set both on a development machine, neither elsewhere |

## Limits

* The classes are read from the compile classpath: compile them first.
* One execution writes one schema.
* The goal does not deploy to a running server: a server reads its schema at start.
* Field numbers are in `schema.lock` ([field numbers](schemas.md#field-numbers)), which the goal does not write.

## Supported versions

| | Version |
| --- | --- |
| Java | 17 or later |
| Maven | tested with 3.10.2 |
| OliviaDB | the plugin and the client at the same version |

## Where the switches are

* **The plan** runs only with `deployed` set.
* **The development deploy** needs both `devDeployTarget` and `devAutoDeploy=true`; never set them in a
  build that produces a release.
* **Skipping:** `-Doliviadb.skip=true`.

Source: [`oliviadb-maven-plugin`](https://github.com/OliviaDB/oliviadb-java/tree/main/oliviadb-maven-plugin).
