// SPDX-License-Identifier: Apache-2.0
package com.example.smoke;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatThrownBy;

import com.oliviadb.client.NativePool;
import com.oliviadb.client.dsl.CanDelete;
import com.oliviadb.client.dsl.CanGet;
import com.oliviadb.client.dsl.CanInsert;
import com.oliviadb.client.dsl.CanList;
import com.oliviadb.client.dsl.CanPut;
import com.oliviadb.client.dsl.CanUpdate;
import com.oliviadb.client.dsl.CollPath;
import com.oliviadb.client.dsl.FieldType;
import com.oliviadb.client.dsl.ModelType;
import com.oliviadb.client.dsl.NodePath;
import com.oliviadb.client.dsl.Patch;
import com.oliviadb.client.dsl.Path;
import com.oliviadb.data.aggregate.AggregateMapping;
import com.oliviadb.data.aggregate.AggregateRepository;
import com.oliviadb.data.aggregate.EnableAggregateRepositories;
import com.oliviadb.gen.inventory.app.Shelf;
import com.oliviadb.spring.client.OliviaDbClientHealthIndicator;
import com.oliviadb.spring.client.OliviaDbConnectionDetails;
import com.oliviadb.testcontainers.OliviaDbContainer;
import java.util.Map;
import java.util.OptionalInt;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.autoconfigure.EnableAutoConfiguration;
import org.springframework.boot.health.contributor.Status;
import org.springframework.boot.test.context.SpringBootTest;
import org.springframework.boot.test.context.TestConfiguration;
import org.springframework.boot.testcontainers.service.connection.ServiceConnection;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;
import org.springframework.dao.DuplicateKeyException;
import org.springframework.dao.OptimisticLockingFailureException;
import org.springframework.data.annotation.Version;

/**
 * Release smoke (0.5.0, #113, #119): {@code @ServiceConnection} auto-wiring with
 * {@link OliviaDbContainer}, Spring Data {@code @Version} optimistic locking conflicts, and
 * {@code save} inserting new entities and failing with {@link DuplicateKeyException} on an
 * existing key.
 */
@SpringBootTest(classes = {SpringDataSmokeTest.App.class, SpringDataSmokeTest.Containers.class})
class SpringDataSmokeTest {

    public record VersionedShelf(String id, String label, int count, @Version Long version) {
        static final ModelType<VersionedShelf> TYPE = ModelType.<VersionedShelf>of("Shelf", Shelf.all().type().layout())
                .key("id", FieldType.string(16))
                .field(1, "label", FieldType.string(40))
                .field(2, "count", FieldType.INT32)
                .build(row -> new VersionedShelf(row.str("id"), row.str("label"), row.int32("count"), null));

        static VersionedShelfNode key(String id) {
            return new VersionedShelfNode(Path.root("Shelf").level(Path.levelOf(id)));
        }
    }

    record VersionedShelfNode(Path path) implements NodePath<VersionedShelf>, CanGet, CanUpdate<Patch>, CanDelete {
        @Override
        public ModelType<VersionedShelf> type() {
            return VersionedShelf.TYPE;
        }

        @Override
        public Patch patch() {
            return new Patch() {};
        }
    }

    record VersionedShelfColl() implements CollPath<VersionedShelf, Shelf.New>, CanList, CanInsert, CanPut {
        @Override
        public Path path() {
            return Path.root("Shelf");
        }

        @Override
        public ModelType<VersionedShelf> type() {
            return VersionedShelf.TYPE;
        }

        @Override
        public OptionalInt grantLimit() {
            return OptionalInt.of(100);
        }
    }

    interface Shelves extends AggregateRepository<VersionedShelf, String> {}

    @Configuration(proxyBeanMethods = false)
    @EnableAutoConfiguration
    @EnableAggregateRepositories(considerNestedRepositories = true)
    static class App {
        @Bean
        AggregateMapping<VersionedShelf, String> shelfMapping() {
            return AggregateMapping.of(
                    VersionedShelf.class,
                    String.class,
                    "id",
                    VersionedShelf::id,
                    VersionedShelf::key,
                    new VersionedShelfColl(),
                    s -> new Shelf.New(s.id(), s.label(), s.count()));
        }
    }

    @TestConfiguration(proxyBeanMethods = false)
    static class Containers {
        @Bean
        @ServiceConnection
        OliviaDbContainer oliviaDbContainer() {
            String image = System.getProperty("oliviadb.image");
            if (image == null || image.isBlank()) {
                throw new IllegalStateException("oliviadb.image system property is required");
            }
            return new OliviaDbContainer(image)
                    .withSchema(java.nio.file.Path.of("src/test/resources/inventory.olv"))
                    .withKey("app", Map.of());
        }
    }

    @Autowired
    OliviaDbConnectionDetails connectionDetails;

    @Autowired
    NativePool nativePool;

    @Autowired
    OliviaDbClientHealthIndicator health;

    @Autowired
    Shelves shelves;

    @Test
    void serviceConnectionWiresStarterWithoutProperties() {
        assertThat(connectionDetails.getUrl()).startsWith("https://");
        assertThat(connectionDetails.getNativeAddress()).contains(":");
        assertThat(connectionDetails.getApiKey()).isNotBlank();
        assertThat(connectionDetails.getCaFile()).isRegularFile();
        assertThat(nativePool.open()).isGreaterThanOrEqualTo(1);
        assertThat(health.health(true).getStatus()).isEqualTo(Status.UP);
    }

    @Test
    void saveInsertDuplicateKeyAndVersionOptimisticLockConflict() {
        VersionedShelf v1 = shelves.save(new VersionedShelf("S1", "initial", 10, null));
        assertThat(v1.version()).isNotNull().isPositive();

        // A new entity (null @Version) with an existing key must insert and fail with DuplicateKeyException.
        assertThatThrownBy(() -> shelves.save(new VersionedShelf("S1", "duplicate", 99, null)))
                .isInstanceOf(DuplicateKeyException.class);

        // An update at the current version succeeds and advances the version.
        VersionedShelf v2 = shelves.save(new VersionedShelf("S1", "updated", 11, v1.version()));
        assertThat(v2.version()).isNotNull().isGreaterThan(v1.version());

        // Saving a stale copy carrying v1's version must fail with OptimisticLockingFailureException.
        assertThatThrownBy(() -> shelves.save(new VersionedShelf("S1", "stale", 42, v1.version())))
                .isInstanceOf(OptimisticLockingFailureException.class);

        VersionedShelf current = shelves.findById("S1").orElseThrow();
        assertThat(current.label()).isEqualTo("updated");
        assertThat(current.count()).isEqualTo(11);
        assertThat(current.version()).isEqualTo(v2.version());
    }
}
