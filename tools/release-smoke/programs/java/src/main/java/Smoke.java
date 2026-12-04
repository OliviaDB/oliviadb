// SPDX-License-Identifier: Apache-2.0
// Release smoke: the Maven Central client against a running server with bank.olv, the same
// checks as programs/python/aggregates.py (native protocol; memory over HTTP).
import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import com.oliviadb.client.NativeClient;
import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.OliviaDbException;
import java.nio.file.Path;
import java.util.List;
import java.util.Map;
import java.util.function.Supplier;

public class Smoke {
    static final ObjectMapper J = new ObjectMapper();

    static void check(boolean cond, String what) {
        if (!cond) {
            System.out.println("FAIL java: " + what);
            System.exit(1);
        }
        System.out.println("ok   java: " + what);
    }

    static JsonNode j(String s) throws Exception {
        return J.readTree(s);
    }

    /** The status of a write: an Ack's, or a refusal's when it is raised. */
    static int status(Supplier<NativeClient.Ack> f) {
        try {
            return f.get().status;
        } catch (OliviaDbException e) {
            return e.status();
        }
    }

    public static void main(String[] args) throws Exception {
        String id = System.getenv("SMOKE_ID") + "JV", a = id + "-A", b = id + "-B", c = "Customer/" + id;
        var tls = new NativeClient.TlsOptions().caFile(Path.of(System.getenv("OLIVIADB_CA_FILE")));
        try (NativeClient db = NativeClient.connectTls(System.getenv("OLIVIADB_NATIVE_HOST"),
                Integer.parseInt(System.getenv("OLIVIADB_NATIVE_PORT")), tls, "token", System.getenv("OLIVIADB_KEY"))) {
            JsonNode cust = j("{\"fields\": {\"name\": \"Grace Hopper\", \"branch\": \"B1\"}}");
            JsonNode acct = j("{\"fields\": {\"currency\": \"EUR\", \"balance\": \"100.00\", \"status\": \"open\"}}");
            int st = status(() -> db.write("POST", c, cust));
            check(st == 201, "insert customer -> 201 (" + st + ")");
            for (String n : List.of(a, b)) {
                st = status(() -> db.write("POST", c + "/Account/" + n, acct));
                check(st == 201, "insert account " + n + " -> 201 (" + st + ")");
            }
            st = status(() -> db.write("POST", c, cust));
            check(st == 409, "insert existing customer -> 409 (" + st + ")");
            var types = db.get(c, Map.of("tree", "true")).nodes().stream().map(n -> n.desc().typeName()).toList();
            check(types.equals(List.of("Customer", "Account", "Account")), "tree read " + types);
            var p1 = db.get(c + "/Account", Map.of("limit", "1"));
            var k1 = p1.nodes().stream().map(NativeClient.Node::segment).toList();
            check(k1.equals(List.of(a)) && p1.next != null, "list page 1 " + k1 + " next=" + p1.next);
            var p2 = db.get(c + "/Account", Map.of("limit", "1", "after", p1.next));
            var k2 = p2.nodes().stream().map(NativeClient.Node::segment).toList();
            check(k2.equals(List.of(b)), "list page 2 " + k2);
            var hits = db.lookup("account_by_number", Map.of("key", b)).nodes();
            check(hits.size() == 1 && hits.get(0).segment().equals(id), "lookup account_by_number -> customer");
            Supplier<String> bal = () -> {
                var n = db.get(c + "/Account/" + a, Map.of()).nodes().get(0);
                return n.json(n.desc().field("balance")).asText();
            };
            st = status(() -> db.write("PATCH", c + "/Account/" + a, J.createObjectNode().set("fields", J.createObjectNode().put("balance", "90.00"))));
            check(st == 200 && bal.get().equals("90.00"), "update balance -> 90.00 (" + st + ")");
            JsonNode ok = j("{\"ops\": [{\"op\": \"insert\", \"path\": \"" + c + "/Account/" + a + "/Entry/2026-12-01T10:00:00Z,1\","
                    + " \"fields\": {\"amount\": \"-12.50\", \"memo\": \"beans\"}},"
                    + " {\"op\": \"update\", \"path\": \"" + c + "/Account/" + a + "\", \"add\": {\"balance\": \"-12.50\"}}]}");
            st = status(() -> db.txn(ok));
            check(st == 200 && bal.get().equals("77.50"), "transaction -> 200, balance 77.50 (" + st + ")");
            JsonNode bad = j("{\"ops\": [{\"op\": \"update\", \"path\": \"" + c + "/Account/" + a + "\", \"add\": {\"balance\": \"-1.00\"}},"
                    + " {\"op\": \"insert\", \"path\": \"" + c + "/Account/" + b + "\", \"fields\": {\"currency\": \"EUR\", \"balance\": \"1.00\", \"status\": \"open\"}}]}");
            st = status(() -> db.txn(bad));
            check(st == 409 && bal.get().equals("77.50"), "failing transaction -> 409, nothing applied (" + st + ")");
            st = status(() -> db.write("DELETE", c, J.createObjectNode()));
            check(st == 403, "delete (not granted) -> 403 (" + st + ")");
            try {
                db.get("Customer/NO-SUCH-ONE", Map.of());
                check(false, "get of a missing node raises");
            } catch (OliviaDbException e) {
                check(e.status() == 404, "get of a missing node -> 404 (" + e.status() + ")");
            }
        }
        var http = OliviaDbClient.builder(java.net.URI.create(System.getenv("OLIVIADB_URL"))).apiKey(System.getenv("OLIVIADB_KEY")).build();
        http.remember(id + "-t", id + "-1", "Ann works at Acme.", List.of("Ann" + id), null);
        var pack = http.recall("Where does Ann" + id + " work?", 300);
        check(pack.text().contains("Acme"), "memory remember/recall over HTTP");
        System.out.println("PASS java");
    }
}
