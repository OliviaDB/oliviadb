// SPDX-License-Identifier: Apache-2.0
import com.oliviadb.client.NativeClient;
import com.oliviadb.client.dsl.CanWatch;
import com.oliviadb.client.dsl.FieldType;
import com.oliviadb.client.dsl.ModelType;
import com.oliviadb.client.dsl.Path;
import com.oliviadb.client.dsl.V2Db;
import java.util.Map;

/** The typed stream of the libraries of this release. */
public class TypedReader {
    public static void read() throws Exception {
        ModelType<Object> shelf = ModelType.<Object>of("Shelf", "sha256:00")
                .key("id", FieldType.string(16))
                .field(1, "label", FieldType.string(40))
                .field(2, "count", FieldType.INT32)
                .build(r -> r);
        CanWatch<Object> all = new CanWatch<>() {
            @Override
            public Path path() {
                return Path.root("Shelf");
            }

            @Override
            public Map<String, ModelType<? extends Object>> watchTypes() {
                return Map.of("Shelf", shelf);
            }
        };
        NativeClient nat = "typed-native".equals(Reader.env("MODE")) ? Reader.nat() : null;
        V2Db db = nat == null ? new V2Db(Reader.http()) : new V2Db(nat);
        try (var stream = db.changes(all)
                .from("start")
                .buffer(4)
                .poll(java.time.Duration.ofMillis(50))
                .stream()) {
            while (stream.hasNext()) {
                if (Reader.take(stream.next().path())) {
                    break;
                }
            }
        }
    }
}
