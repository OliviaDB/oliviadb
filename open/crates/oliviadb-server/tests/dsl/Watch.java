// SPDX-License-Identifier: Apache-2.0
// Watching in API 2 (spec sdk-dsl 3.8) against a server; the same writes and expected changes, worked out
// by hand, as watch.py, watch.ts and watch.rs.

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.dsl.Change;
import com.oliviadb.client.dsl.V2Db;
import com.oliviadb.gen.books.lister.v2.BooksListerV2;
import com.oliviadb.gen.books.lister.v2.BooksListerV2.AccountChange;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.util.ArrayList;
import java.util.List;

public class Watch {
    static void check(boolean ok, Object what) {
        if (!ok) {
            throw new AssertionError(String.valueOf(what));
        }
    }

    static void equal(Object a, Object b) {
        check(java.util.Objects.equals(a, b), a + " is not " + b);
    }

    static void write(String method, String path, String body) throws Exception {
        var request = HttpRequest.newBuilder(URI.create(System.getenv("OLIVIADB_URL") + "/v1/aggregates/" + path))
                .header("authorization", "Token k-loader")
                .header("content-type", "application/json")
                .method(method, body == null ? HttpRequest.BodyPublishers.noBody() : HttpRequest.BodyPublishers.ofString(body))
                .build();
        var answer = HttpClient.newHttpClient().send(request, HttpResponse.BodyHandlers.ofString());
        check(answer.statusCode() / 100 == 2, method + " " + path + ": " + answer.statusCode() + " " + answer.body());
    }

    static String brief(AccountChange c) {
        if (c == null) {
            return null;
        }
        if (c instanceof AccountChange.OfAccount a) {
            var owner = a.node().owner();
            return "Account " + a.node().key().id() + " " + owner.map(o -> o.text()).orElse("-");
        }
        var t = ((AccountChange.OfTxn) c).node();
        return "Txn " + t.key().seq() + " " + t.note();
    }

    static List<String> row(Change<AccountChange> c) {
        return java.util.Arrays.asList(c.op(), c.type(), brief(c.before()), brief(c.after()));
    }

    public static void main(String[] args) throws Exception {
        var db = new V2Db(OliviaDbClient.builder(URI.create(System.getenv("OLIVIADB_URL"))).apiKey("k-ops").build());
        var every = db.changes(BooksListerV2.watchAccounts()).stream();
        var one = db.changes(BooksListerV2.watchAccounts(new BooksListerV2.AccountKey("A7"))).stream();
        write("POST", "Account/A6", "{\"fields\":{\"owner\":\"K1\"}}");
        write("POST", "Account/A7", "{\"fields\":{\"owner\":\"K2\"}}");
        write("POST", "Account/A6/Txn/1", "{\"fields\":{\"note\":\"t\"}}");
        write("PATCH", "Account/A6", "{\"fields\":{\"owner\":\"K2\"}}");
        write("DELETE", "Account/A6/Txn/1", null);
        var expected = List.of(
                java.util.Arrays.asList("insert", "Account", null, "Account A6 K1"),
                java.util.Arrays.asList("insert", "Account", null, "Account A7 K2"),
                java.util.Arrays.asList("insert", "Txn", null, "Txn 1 t"),
                java.util.Arrays.asList("replace", "Account", "Account A6 K1", "Account A6 K2"),
                java.util.Arrays.asList("delete", "Txn", "Txn 1 t", null));
        var got = new ArrayList<List<String>>();
        for (int i = 0; i < expected.size(); i++) {
            got.add(row(every.next()));
        }
        equal(got, expected);
        var seen = one.next();
        equal(seen.op(), "insert");
        equal(seen.path(), "Account/A7");
        equal(brief(seen.after()), "Account A7 K2");
        // A stream goes on from its position: nothing is left of the writes above.
        var position = every.position().orElseThrow();
        write("PATCH", "Account/A7", "{\"fields\":{\"owner\":\"K1\"}}");
        var again = db.changes(BooksListerV2.watchAccounts()).from(position).stream();
        var next = again.next();
        equal(next.op(), "replace");
        equal(next.path(), "Account/A7");
        every.close();
        one.close();
        again.close();
        System.out.println("java watch ok");
    }
}
