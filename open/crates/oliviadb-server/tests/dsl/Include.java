// SPDX-License-Identifier: Apache-2.0
// Include of API 2 (spec sdk-dsl 3.7) against a server; the same steps and expectations, worked out by hand
// from the data of dsl_server::start_include, as include.py, include.ts and include.rs.

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.OliviaDbException;
import com.oliviadb.client.Snapshot;
import com.oliviadb.client.dsl.V2Db;
import com.oliviadb.client.v2.Included;
import com.oliviadb.gen.books.lister.v2.BooksListerV2;
import com.oliviadb.gen.books.plain.v2.BooksPlainV2;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.util.List;

public class Include {
    static void check(boolean ok, Object what) {
        if (!ok) {
            throw new AssertionError(String.valueOf(what));
        }
    }

    static void equal(Object a, Object b) {
        check(a.equals(b), a + " is not " + b);
    }

    static OliviaDbClient client(String key) {
        return OliviaDbClient.builder(URI.create(System.getenv("OLIVIADB_URL"))).apiKey(key).build();
    }

    static void rename(String name) throws Exception {
        var request = HttpRequest.newBuilder(URI.create(System.getenv("OLIVIADB_URL") + "/v1/aggregates/Customer/K1"))
                .header("authorization", "Token k-loader")
                .header("content-type", "application/json")
                .method("PATCH", HttpRequest.BodyPublishers.ofString("{\"fields\":{\"name\":\"" + name + "\"}}"))
                .build();
        var answer = HttpClient.newHttpClient().send(request, HttpResponse.BodyHandlers.ofString());
        equal(answer.statusCode(), 200);
    }

    public static void main(String[] args) throws Exception {
        var db = new V2Db(client("k-ops"));
        var other = new V2Db(client("k-poster"));
        var a = BooksListerV2.listAccounts().limit(5);
        var page = db.list(a);
        var got = db.include(page, BooksListerV2.AccountInclude.OWNER);
        equal(List.copyOf(got.targets().keySet()), List.of("K1", "K2"));
        equal(got.targets().get("K1").name(), "Ann");
        equal(got.targets().get("K2").name(), "Bob");
        check(got.oneState(), "one state");
        equal(List.copyOf(got.failed().keySet()), List.of("K3"));
        check(got.failed().get("K3") instanceof OliviaDbException.NotFoundException, got.failed());
        equal(got.get(page.items().get(0).owner()).orElseThrow().name(), "Ann");
        check(got.get(page.items().get(3).owner()).isEmpty(), "A4 has no owner");
        // A target of a child type: the reference names both levels.
        var last = db.include(page, BooksListerV2.AccountInclude.LAST);
        equal(last.get(page.items().get(0).last()).orElseThrow().note(), "first");
        equal(List.copyOf(last.targets().keySet()), List.of("A2/1"));
        check(last.failed().isEmpty(), last.failed());

        // The targets are read at the page's version, or as they are now when the profile has no as_of.
        var old = other.list(BooksPlainV2.listAccounts().limit(5));
        page = db.list(a);
        rename("Zed");
        equal(db.include(page, BooksListerV2.AccountInclude.OWNER).targets().get("K1").name(), "Ann");
        var now = other.include(old, BooksPlainV2.AccountInclude.OWNER);
        equal(now.targets().get("K1").name(), "Zed");
        check(!now.oneState(), "not one state");
        rename("Ann");

        // A page whose items name nothing is one state also without as_of.
        var a4 = new BooksPlainV2.AccountKey("A4");
        var empty = other.list(BooksPlainV2.listAccounts().from(a4).to(a4));
        var none = other.include(empty, BooksPlainV2.AccountInclude.OWNER);
        check(none.targets().isEmpty() && none.failed().isEmpty() && none.oneState(), none);

        // `snapshot` required: no include without as_of.
        var strict = other.list(BooksPlainV2.listAccounts().limit(2).snapshot(Snapshot.REQUIRED));
        try {
            other.include(strict, BooksPlainV2.AccountInclude.OWNER);
            throw new AssertionError("a profile without as_of cannot promise one state");
        } catch (OliviaDbException.ForbiddenException e) {
            // expected
        }

        // More targets than one batchGet takes.
        var many = db.include(
                db.list(BooksListerV2.listAccounts().from(new BooksListerV2.AccountKey("B100")).limit(200)),
                BooksListerV2.AccountInclude.OWNER);
        equal(many.page().items().size(), 105);
        equal(many.targets().size(), 105);
        equal(many.targets().get("C204").name(), "n204");
        System.out.println("java include ok");
    }
}
