// SPDX-License-Identifier: Apache-2.0
import com.oliviadb.client.NativeClient;
import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.OliviaDbException;
import com.oliviadb.client.dsl.Change;
import com.oliviadb.gen.compat.compat.CompatDb;
import com.oliviadb.gen.compat.compat.CompatHttpDb;
import com.oliviadb.gen.compat.compat.CompatNativeDb;
import com.oliviadb.gen.compat.compat.Shelf;
import java.net.URI;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

/** As typed.py, with oliviadb-client and the generated Java. */
public class Typed {
    static String env(String k) {
        return System.getenv().getOrDefault(k, "");
    }

    static void check(boolean ok, Object what) {
        if (!ok) {
            throw new AssertionError(String.valueOf(what));
        }
    }

    public static void main(String[] args) throws Exception {
        boolean http = "typed-http".equals(env("MODE"));
        CompatDb db;
        CompatHttpDb httpDb = null;
        CompatNativeDb nativeDb = null;
        if (http) {
            var b = OliviaDbClient.builder(URI.create(env("URL"))).apiKey(env("KEY"));
            if (!env("CA").isEmpty()) {
                b.caFile(Path.of(env("CA")));
            }
            var client = b.build();
            db = new CompatDb(client);
            httpDb = new CompatHttpDb(client);
        } else {
            String[] at = env("NATIVE").split(":");
            var tls = new NativeClient.TlsOptions();
            var client = env("CA").isEmpty()
                    ? NativeClient.connectTcp(at[0], Integer.parseInt(at[1]), "token", env("KEY"))
                    : NativeClient.connectTls(
                            at[0], Integer.parseInt(at[1]), tls.caFile(Path.of(env("CA"))), "token", env("KEY"));
            db = new CompatDb(client);
            nativeDb = new CompatNativeDb(client);
        }
        String a = env("P") + "1";
        String b = env("P") + "2";
        db.insert(Shelf.all(), new Shelf.New(a, "a", 1));
        db.insert(Shelf.all(), new Shelf.New(b, "b", 2));
        check(db.get(Shelf.key(a)).send().count() == 1, "the insert");
        db.update(Shelf.key(a), p -> p.setCount(5));
        check(db.get(Shelf.key(a)).send().count() == 5, "the update");
        db.txn(t -> t.updateChecked(Shelf.key(a), m -> new Shelf(m.id(), m.label(), m.count() + 1, m.path())));
        check(db.get(Shelf.key(a)).send().count() == 6, "the transaction");
        var ids = db.list(Shelf.all()).send().nodes().stream().map(Shelf::id).toList();
        check(ids.contains(a) && ids.contains(b), ids);
        db.delete(Shelf.key(b));
        try {
            db.get(Shelf.key(b)).send();
            check(false, "the deleted node is read");
        } catch (OliviaDbException.NotFoundException expected) {
            // gone
        }
        String pa = "Shelf/" + a;
        String pb = "Shelf/" + b;
        List<String> seen = new ArrayList<>();
        if (http) {
            String from = "start";
            while (!seen.contains("delete " + pb)) {
                var batch = httpDb.watch(Shelf.any()).from(from).limit(1000).send();
                check(!batch.changes().isEmpty(), "the batches end before the delete");
                for (Change<?> c : batch.changes()) {
                    seen.add(line(c));
                }
                from = batch.position();
            }
        } else {
            var stream = nativeDb.watch(Shelf.any()).from("start").stream();
            for (Change<?> c : stream) {
                seen.add(line(c));
                if (seen.contains("delete " + pb)) {
                    break;
                }
            }
        }
        check(ops(seen, pa).equals(List.of("insert", "replace", "replace")), ops(seen, pa));
        check(ops(seen, pb).equals(List.of("insert", "delete")), ops(seen, pb));
        System.out.println("ok");
        System.exit(0);
    }

    static String line(Change<?> c) {
        return String.valueOf(c.op()).toLowerCase(Locale.ROOT) + " " + c.path();
    }

    static List<String> ops(List<String> seen, String path) {
        return seen.stream()
                .filter(s -> s.endsWith(" " + path))
                .map(s -> s.substring(0, s.indexOf(' ')))
                .toList();
    }
}
