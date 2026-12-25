// SPDX-License-Identifier: Apache-2.0
import com.oliviadb.client.NativeClient;
import com.oliviadb.client.OliviaDbClient;
import java.net.URI;
import java.nio.file.Path;
import java.util.List;

/** As reader.py, with oliviadb-client. */
public class Reader {
    static final int COUNT = Integer.parseInt(env("COUNT"));
    static int seen;

    static String env(String k) {
        return System.getenv().getOrDefault(k, "");
    }

    static OliviaDbClient http() {
        var b = OliviaDbClient.builder(URI.create(env("URL"))).apiKey(env("KEY"));
        if (!env("CA").isEmpty()) {
            b.caFile(Path.of(env("CA")));
        }
        return b.build();
    }

    static NativeClient nat() {
        String[] at = env("NATIVE").split(":");
        int port = Integer.parseInt(at[1]);
        if (env("CA").isEmpty()) {
            return NativeClient.connectTcp(at[0], port, "token", env("KEY"));
        }
        var tls = new NativeClient.TlsOptions().caFile(Path.of(env("CA")));
        return NativeClient.connectTls(at[0], port, tls, "token", env("KEY"));
    }

    /** Prints one change; true when COUNT have been read. */
    static boolean take(String path) throws InterruptedException {
        System.out.println("c " + path);
        System.out.flush();
        if (++seen == 10) {
            Thread.sleep(1500);
        }
        return seen == COUNT;
    }

    public static void main(String[] args) {
        try {
            switch (env("MODE")) {
                case "raw-http" -> {
                    try (var events = http().changeStream(List.of("Shelf"), "start")) {
                        while (events.hasNext()) {
                            var e = events.next();
                            if (take(e.data().path("path").asText())) {
                                break;
                            }
                        }
                    }
                }
                case "raw-native" -> {
                    try (var changes = nat().changes(List.of("Shelf"), "start")) {
                        for (var c : changes) {
                            if (take(c.toJson().path("path").asText())) {
                                break;
                            }
                        }
                    }
                }
                default -> Class.forName("TypedReader").getMethod("read").invoke(null);
            }
            System.out.println(seen == COUNT ? "ok" : "ended after " + seen);
        } catch (Exception e) {
            Throwable why = e instanceof java.lang.reflect.InvocationTargetException i ? i.getCause() : e;
            if (!(why instanceof com.oliviadb.client.OliviaDbException)) {
                why.printStackTrace();
                System.exit(1);
            }
            System.out.println("refused: " + why.toString().replace('\n', ' '));
        }
        System.exit(0);
    }
}
