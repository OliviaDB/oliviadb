<!-- SPDX-License-Identifier: Apache-2.0 -->
# Java: change and deploy the schema

The schema file comes from your classes. Keep the deployed one under version control: the next change
is planned against it.

```sh
mvn compile oliviadb:schema                                          # write the file
oliviadb schema check schema.olv
mvn compile oliviadb:schema -Doliviadb.deployed=$PWD/deployed.olv    # what a change does to the data
```

Then write the lock file and commit it with the schema ([field numbers](#commit-the-field-numbers)).
It keeps the number each field is stored under, the discriminator of a variant included:

```sh
oliviadb schema lock schema.olv
```

A change needs a higher version (`schema.version` in the pom of [the model](model.md), and the number given to `open`). Here a
new optional field is added to the [model](model.md), in a copy of the project so that the step can be
run as it is:

<!-- test: guide-model-java-classes/05-plan.sh -->
```sh
cp schema.olv deployed.olv
rm -rf next && mkdir next && cp -r pom.xml src next/
awk '/@ChildCollection/ { print "    @Field(number = 7, type = \"string(20)\")"; print "    Optional<String> phone = Optional.empty();"; print "" } { print }' \
    src/main/java/shop/Customer.java > next/src/main/java/shop/Customer.java
(cd next && mvn -B -q compile oliviadb:schema -Dschema.version=2 -Doliviadb.deployed=$PWD/../deployed.olv)
grep -c 'phone: string(20) optional' next/schema.olv
```

<!-- test: guide-model-java-classes/05-plan.out -->
```text
1
```

## Rename a field

Give the field its new name, name the old one in `renamedFrom` and keep the number:

<!-- test: guide-model-java-classes/07-rename.sh -->
```sh
cp schema.olv deployed.olv
rm -rf renamed && mkdir renamed && cp -r pom.xml src renamed/
sed -e 's/Optional<String> note = /Optional<String> memo = /' -e 's/type = "string(200)", pii = true/renamedFrom = "note", &/' \
    src/main/java/shop/Customer.java > renamed/src/main/java/shop/Customer.java
perl -pi -e 's/\.note\b/.memo/g; s/\.NOTE\b/.MEMO/g' renamed/src/main/java/shop/*.java    # the code that used the field
(cd renamed && mvn -B -q compile oliviadb:schema -Dschema.version=2 -Doliviadb.deployed=$PWD/../deployed.olv)
grep -o 'memo: string(200) renamed from note' renamed/schema.olv
```

<!-- test: guide-model-java-classes/07-rename.out -->
```text
memo: string(200) renamed from note
```

The class then reads `@Field(number = 6, renamedFrom = "note", type = "string(200)", pii = true)` on
`memo`. The plan reports the rename; the number is the field's identity, so it keeps the data.

Raise the version, plan against the deployed schema and deploy, as above. Records already stored
need no rewrite: a field keeps its number, and the server answers every record under the new name,
and filters, orders and finds records by it. Code that still uses the old name no longer sees the
field, so deploy it together with the schema. The change stream shows a version written before the
rename under the name it was written with. A server of release 0.7.0 or earlier answers older records under the
old name: renaming needs server 0.7.1, and on 0.7.0 do not rename a field of a type that has
records. After a rename, an index on the field is built again at the first start, and the requests
that need it answer 503 `index-building` until it is complete
([upgrading](../../upgrade-0.7.1.md#records-stored-before-a-field-was-renamed-or-removed)).

With Docker only, plan with the image. Write the new file without `-Doliviadb.deployed` (that step
runs the `oliviadb` command), then:

```sh
docker run --rm -v "$PWD:/w:ro" -w /w --entrypoint oliviadb ghcr.io/oliviadb/oliviadb:0.7.1 \
  schema plan schema.olv --against deployed.olv
```

A change that would break stored data is refused with the reason, and the build fails. Then deploy the
new file as [any schema](../../schemas.md#check-it-and-deploy-it): name it in the server's
configuration and restart.

### Old records after a rename

A whole run: a product is stored, the field `name` is renamed, and the record is read, updated and
found through the index under the new name.

`pom.xml`:

<!-- test: guide-rename-java/pom.xml -->
```xml
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>products</artifactId>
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
      <!-- From JDK 23 the annotation processor that writes Product_ must be named. -->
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
        <groupId>org.codehaus.mojo</groupId>
        <artifactId>exec-maven-plugin</artifactId>
        <version>3.6.3</version>
        <configuration>
          <mainClass>${main}</mainClass>
        </configuration>
      </plugin>
    </plugins>
  </build>
</project>
```

<!-- test: guide-rename-java/src/main/java/v1/Product.java -->
```java
package v1;

import com.oliviadb.client.schema.Aggregate;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Index;
import com.oliviadb.client.schema.Key;
import com.oliviadb.client.schema.Profile;
import java.math.BigDecimal;

@Aggregate(name = "Product")
@Index(name = "product_by_name", fields = "name", unique = true)
@Profile(
        name = "app",
        service = "dev",
        settings = {"consistency strong", "idempotency keep 1d", "txn scope aggregate"},
        grants = {
            "get Product/{id}",
            "insert Product",
            "update Product/{id}",
            "lookup product_by_name -> Product"
        })
public class Product {
    @Key(type = "string(8)")
    String id;

    @Field(number = 1, type = "string(80)")
    String name;

    @Field(number = 2, type = "decimal(12,2)")
    BigDecimal price;

    Product() {}

    Product(String id, String name, BigDecimal price) {
        this.id = id;
        this.name = name;
        this.price = price;
    }
}
```

<!-- test: guide-rename-java/src/main/java/v1/Seed.java -->
```java
package v1;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.schema.SchemaEmitter;
import java.math.BigDecimal;
import java.net.URI;
import java.nio.file.Files;
import java.nio.file.Path;

public final class Seed {
    public static void main(String[] args) throws Exception {
        if (args.length > 0) {
            Files.writeString(Path.of(args[0]), SchemaEmitter.emit("products", 1, Product.class));
            return;
        }
        var url = System.getenv().getOrDefault("OLIVIADB_URL", "http://127.0.0.1:8443");
        try (var client = OliviaDbClient.builder(URI.create(url)).apiKey(System.getenv("OLIVIADB_API_KEY")).build()) {
            EntityDb db = EntityDb.open(client, "products", 1, Product.class);
            db.insert(new Product("p1", "Desk lamp", new BigDecimal("10.00")));
        }
    }
}
```

<!-- test: guide-rename-java/01-server.sh -->
```sh
mvn -B -q compile exec:java -Dmain=v1.Seed -Dexec.args=products.olv
oliviadb dev products.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-rename-java/02-seed.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q compile exec:java -Dmain=v1.Seed
```

Then the class says the new name, and the schema version goes up (here in a second package):

<!-- test: guide-rename-java/src/main/java/v2/Product.java -->
```java
package v2;

import com.oliviadb.client.schema.Aggregate;
import com.oliviadb.client.schema.Field;
import com.oliviadb.client.schema.Index;
import com.oliviadb.client.schema.Key;
import com.oliviadb.client.schema.Profile;
import java.math.BigDecimal;

@Aggregate(name = "Product")
@Index(name = "product_by_name", fields = "fullName", unique = true)
@Profile(
        name = "app",
        service = "dev",
        settings = {"consistency strong", "idempotency keep 1d", "txn scope aggregate"},
        grants = {
            "get Product/{id}",
            "insert Product",
            "update Product/{id}",
            "lookup product_by_name -> Product"
        })
public class Product {
    @Key(type = "string(8)")
    String id;

    @Field(number = 1, type = "string(80)", renamedFrom = "name")
    String fullName;

    @Field(number = 2, type = "decimal(12,2)")
    BigDecimal price;

    Product() {}

    Product(String id, String fullName, BigDecimal price) {
        this.id = id;
        this.fullName = fullName;
        this.price = price;
    }
}
```

<!-- test: guide-rename-java/src/main/java/v2/Read.java -->
```java
package v2;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.model.EntityDb;
import com.oliviadb.client.schema.SchemaEmitter;
import java.math.BigDecimal;
import java.net.URI;
import java.nio.file.Files;
import java.nio.file.Path;

public final class Read {
    public static void main(String[] args) throws Exception {
        if (args.length > 0) {
            Files.writeString(Path.of(args[0]), SchemaEmitter.emit("products", 2, Product.class));
            return;
        }
        var url = System.getenv().getOrDefault("OLIVIADB_URL", "http://127.0.0.1:8443");
        try (var client = OliviaDbClient.builder(URI.create(url)).apiKey(System.getenv("OLIVIADB_API_KEY")).build()) {
            EntityDb db = EntityDb.open(client, "products", 2, Product.class);
            var products = db.repository(Product.class);
            var at = db.ref(Product.class, "p1");
            var old = products.get(at); // written before the rename
            System.out.println(old.fullName + " " + old.price);
            old.price = new BigDecimal("12.00");
            db.save(old);
            System.out.println("updated: " + products.get(at).price);
            var found = products.findBy(Product_.FULL_NAME, "Desk lamp").orElseThrow();
            System.out.println("found by the new name: " + found.id);
        }
    }
}
```

<!-- test: guide-rename-java/03-rename.sh -->
```sh
kill "$(cat oliviadb.pid)"
# the new server opens the store after the old one has ended
while kill -0 "$(cat oliviadb.pid)" 2>/dev/null; do sleep 0.2; done
mvn -B -q compile exec:java -Dmain=v2.Read -Dexec.args=products.olv
oliviadb dev products.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-rename-java/04-read.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q compile exec:java -Dmain=v2.Read
```

<!-- test: guide-rename-java/04-read.out -->
```text
Desk lamp 10.00
updated: 12.00
found by the new name: p1
```

## Commit the field numbers

The `oliviadb:schema` goal writes the schema and no lock file. The lock file keeps the number each field is stored under;
write it from the schema and commit both (where `.gitignore` excludes `*.lock`, add `!schema.lock`):

```sh
oliviadb schema lock schema.olv     # writes or updates schema.lock
git add schema.olv schema.lock
```

Run it again after every change of the classes. Without it the server and the embedded database
report at each open that no lock file states the field numbers
([field numbers](../../schemas.md#field-numbers)).


!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add <field> to our <class>: raise the schema version, show me
    the output of the plan against the deployed schema, and tell me what old clients will see.
    ```
