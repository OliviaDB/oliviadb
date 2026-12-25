// SPDX-License-Identifier: Apache-2.0
// The teller profile of spec/schema/examples/bank.olv through its typed Java code: the same
// requests and hand-worked expectations as teller.rs.
import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.OliviaDbException;
import com.oliviadb.client.dsl.Page;
import com.oliviadb.client.dsl.Position;
import com.oliviadb.gen.bank.teller.AccountStatus;
import com.oliviadb.gen.bank.teller.BankDb;
import com.oliviadb.gen.bank.teller.Customer;
import com.oliviadb.gen.bank.teller.CustomerKind;
import com.oliviadb.gen.bank.teller.Index;
import com.oliviadb.gen.bank.teller.Note;
import com.oliviadb.gen.bank.teller.Txn;
import java.net.URI;
import java.util.List;
import java.util.Objects;
import java.util.Optional;

public class Teller {
    static final String T1 = "2026-11-30T08:00:00.000000Z";

    static void eq(Object a, Object b, String what) {
        if (!Objects.equals(a, b)) {
            throw new AssertionError(what + ": " + a + " != " + b);
        }
    }

    static int status(Runnable r) {
        try {
            r.run();
        } catch (OliviaDbException e) {
            return e.status();
        }
        throw new AssertionError("expected a refusal");
    }

    static List<String> amounts(Page<Txn> p) {
        return p.nodes().stream().map(t -> t.amount().toPlainString()).toList();
    }

    public static void main(String[] args) {
        var db = new BankDb(OliviaDbClient.builder(URI.create(System.getenv("OLIVIADB_URL"))).apiKey(System.getenv("OLIVIADB_KEY")).build());
        // get Customer/{id} fields(name, branch, kind): the case without the fields it hides.
        Customer n = db.get(Customer.key("C1")).send();
        eq(List.of(n.id(), n.name(), n.branch(), n.kind()), List.of("C1", "Ada Lovelace", "B1", new CustomerKind.Retail()), "customer");
        // A key that needs percent-encoding ("C 4/x" is Customer/C%204%2Fx).
        eq(Customer.key("C 4/x").path().text(), "Customer/C%204%2Fx", "encoded");
        eq(db.get(Customer.key("C 4/x")).send().name(), "Di Slash", "encoded key");
        // Another branch's customer is hidden by rows: 404, as if absent.
        eq(status(() -> db.get(Customer.key("C2")).send()), 404, "C2");
        eq(status(() -> db.get(Customer.key("C9")).send()), 404, "C9");

        // list Customer/{id}/Account
        var p = db.list(Customer.key("C1").accounts()).send();
        eq(List.of(p.nodes().size()), List.of(1), "accounts");
        eq(p.next(), null, "next");
        var a = p.nodes().get(0);
        eq(List.of(a.number(), a.currency(), a.balance().toPlainString(), a.status()), List.of("A1", "EUR", "100.00", AccountStatus.OPEN), "A1");

        // range Customer/{id}/Account/{n}/Txn by posted limit 100: newest first, equal keys newest first (spec/path-keys.md)
        // too; pages of two.
        var p1 = db.list(Customer.key("C1").account("A1").txns()).limit(2).send();
        eq(amounts(p1), List.of("-12.00", "-3.00"), "page 1");
        eq(List.of(p1.nodes().get(0).posted().toString(), p1.nodes().get(0).seq()), List.of("2026-12-01T09:30:00Z", 1), "key");
        var p2 = db.list(Customer.key("C1").account("A1").txns()).limit(2).afterNext(p1.next()).send();
        eq(amounts(p2), List.of("-4.50"), "page 2");
        eq(p2.next(), null, "last page");
        var all = db.list(Customer.key("C1").account("A1").txns()).send();
        eq(amounts(all), List.of("-12.00", "-3.00", "-4.50"), "all");
        eq(List.of(all.nodes().get(1).merchant().text(), all.nodes().get(1).note()), List.of("M1", "espresso"), "txn fields");
        // The two twins with key (T1, 1) are distinct nodes, each named by its ordinal.
        if (all.nodes().get(1).ordinal() == null || all.nodes().get(1).ordinal().equals(all.nodes().get(2).ordinal())) {
            throw new AssertionError("twins' ordinals");
        }
        // prefix: the first key part.
        eq(amounts(db.list(Customer.key("C1").account("A1").txns()).prefix(T1).send()), List.of("-3.00", "-4.50"), "prefix");
        // count (native-protocol.md 4.6): the nodes the profile shows. A count past the first page reads
        // at that page's version (as_of), which this profile (consistency strong) does not allow (403 on
        // the wire); the client repeats such a page without as_of, so the count is the real one.
        var txns = Customer.key("C1").account("A1").txns();
        eq(db.list(txns).count(), 3L, "count");
        eq(db.list(txns).limit(2).count(), 3L, "count pages");
        // where: the nodes of a page that hold the value.
        eq(amounts(db.list(txns, w -> w.merchant(new com.oliviadb.client.dsl.Ref<>("M1"))).send()), List.of("-3.00", "-4.50"), "where");
        eq(db.list(txns, w -> w.merchant(new com.oliviadb.client.dsl.Ref<>("M2"))).count(), 1L, "where count");
        // A page holds at most `limit` matches: the first match, and the listing goes on.
        var first = db.list(txns, w -> w.merchant(new com.oliviadb.client.dsl.Ref<>("M1"))).limit(1).send();
        eq(amounts(first), List.of("-3.00"), "where first page");
        eq(first.next() != null, true, "where first page goes on");
        // More than the grant's limit is refused before anything is sent (the server's 403 is the same
        // refusal), and a listing without limit(n) asks for the limit, not the server's default.
        try {
            db.list(Customer.key("C1").account("A1").txns()).limit(101);
            throw new AssertionError("limit 101 over a grant of 100");
        } catch (IllegalArgumentException e) {
            eq(e.getMessage().contains("at most 100"), true, "limit");
        }
        eq(db.list(Customer.key("C1").account("A1").txns()).send().nodes().size() <= 100, true, "default limit");

        // update Customer/{id}/Account/{n} fields(status): the patch has no other field.
        db.update(Customer.key("C1").account("A1"), x -> x.setStatus(AccountStatus.CLOSED));
        eq(db.list(Customer.key("C1").accounts()).send().nodes().get(0).status(), AccountStatus.CLOSED, "closed");

        // insert Customer/{id}/Note: an unkeyed twin, at the end, then one before it.
        String o1 = db.insert(Customer.key("C1").notes(), new Note.New("called back")).path().replace("Customer/C1/Note/~", "");
        String o2 = db.insert(Customer.key("C1").notes(), new Note.New("first"), Position.before(o1)).path()
                .replace("Customer/C1/Note/~", "");
        if (o2.compareTo(o1) >= 0) {
            throw new AssertionError("before: a smaller ordinal (" + o2 + " < " + o1 + ")");
        }
        // Under another branch's customer the parent is not visible.
        eq(status(() -> db.insert(Customer.key("C2").notes(), new Note.New("x"))), 404, "C2 note");

        // lookup card_by_pan -> Customer: the record's root as the get grant shows it.
        eq(db.lookup(Index.cardByPan("4111111111111111")).send().map(h -> h.root().name()), Optional.of("Ada Lovelace"), "lookup");
        eq(db.lookup(Index.cardByPan("5500000000000004")).send(), Optional.empty(), "another branch's card");
        System.out.println("dsl Teller.java: ok");
    }
}
