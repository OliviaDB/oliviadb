// SPDX-License-Identifier: Apache-2.0
// The kyc_agent profile of spec/schema/examples/bank.olv through its typed Java code, after
// Teller.java ran: the same requests and hand-worked expectations as kyc.rs.
import com.oliviadb.client.NativeClient;
import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.OliviaDbException;
import com.oliviadb.client.dsl.Change;
import com.oliviadb.client.dsl.Children;
import com.oliviadb.gen.bank.kyc.Account;
import com.oliviadb.gen.bank.kyc.AccountChange;
import com.oliviadb.gen.bank.kyc.AccountStatus;
import com.oliviadb.gen.bank.kyc.BankHttpDb;
import com.oliviadb.gen.bank.kyc.BankNativeDb;
import com.oliviadb.gen.bank.kyc.Customer;
import com.oliviadb.gen.bank.kyc.CustomerKind;
import com.oliviadb.gen.bank.kyc.Txn;
import java.net.URI;
import java.util.ArrayList;
import java.util.List;
import java.util.Objects;

public class Kyc {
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

    static List<String> seen(Change<AccountChange> c) {
        AccountChange n = c.after() != null ? c.after() : c.before();
        return List.of(c.op(), n instanceof Account ? c.path() : "Txn");
    }

    public static void main(String[] args) {
        String key = System.getenv("OLIVIADB_KEY");
        var db = new BankHttpDb(OliviaDbClient.builder(URI.create(System.getenv("OLIVIADB_URL"))).apiKey(key).build());
        // get Customer/{id}/** except Customer/Account/Txn.note
        Customer t = db.get(Customer.key("C2")).tree().send();
        eq(List.of(t.name(), t.branch(), t.kind()), List.of("[masked]", "B2", new CustomerKind.Corporate("HRB 1")), "C2");
        if (!t.taxId().startsWith("tok:")) {
            throw new AssertionError(t.taxId());
        }
        Account a9 = t.accounts().get(0);
        eq(List.of(t.accounts().size(), a9.number(), a9.currency(), a9.balance().toPlainString(), a9.txns()), List.of(1, "A9", "USD", "5.50", List.of()), "A9");
        eq(List.of(t.cards().get(0).pan(), t.cards().get(0).account().text(), t.notes()), List.of("5500000000000004", "A9", List.of()), "card");

        Customer c1 = db.get(Customer.key("C1")).tree().send();
        eq(c1.kind(), new CustomerKind.Retail("[masked]"), "masked birth date");
        Account a1 = c1.accounts().get(0);
        eq(a1.status(), AccountStatus.CLOSED, "teller closed it");
        eq(a1.txns().stream().map(x -> x.amount().toPlainString() + " " + x.merchant().text()).toList(), List.of("-12.00 M2", "-3.00 M1", "-4.50 M1"), "txns");
        eq(c1.notes().stream().map(x -> x.text()).toList(), List.of("first", "called back"), "teller put the second note before the first");
        // Continue a cut listing at the tree's snapshot, although there is no explicit list grant.
        var owner = Customer.key("C1");
        var firstNotes = Children.page(db.get(owner).tree().each(1).send().notes());
        eq(firstNotes.nodes().get(0).text(), "first", "first note in the tree");
        var laterNotes = db.list(owner.notes()).asOf(firstNotes.version()).afterNext(firstNotes.next()).send();
        eq(laterNotes.nodes().stream().map(n -> n.text()).toList(), List.of("called back"), "typed continuation");
        eq(laterNotes.version(), firstNotes.version(), "continuation uses the tree snapshot");
        // as_of allowed: the account before teller's update.
        Customer old = db.get(Customer.key("C1")).tree().asOf(Long.parseLong(System.getenv("OLIVIADB_BEFORE"))).send();
        eq(old.accounts().get(0).status(), AccountStatus.OPEN, "as of");
        // `get Customer/{id}/**` grants each node of the subtree by its own path, with its subtree.
        var own = db.get(Customer.key("C1").account("A1")).tree().send();
        eq(List.of(own.status(), own.txns().size()), List.of(AccountStatus.CLOSED, 3), "A1 by its own path");
        // Branch B3 is outside the agent's rows.
        eq(status(() -> db.get(Customer.key("C3")).tree().send()), 404, "C3");

        // search Customer by text budget 4000 tokens
        var s = db.search(Customer.search(), "HRB").send();
        eq(s.size(), 1, "hits");
        if (!(s.get(0).hit() instanceof Customer h)) {
            throw new AssertionError("a customer, not " + s.get(0).hit());
        }
        eq(List.of(s.get(0).path(), h.kind()), List.of("Customer/C2", new CustomerKind.Corporate("HRB 1")), "hit");
        eq(db.search(Customer.search(), "Lovelace").send().size(), 0, "a masked name does not rank");
        eq(status(() -> db.search(Customer.search(), "HRB").budget(4001).send()), 403, "over the budget");

        // watch Customer/*/Account: the accounts and their transactions as loaded, then teller's update.
        var expected = List.of(
                List.of("insert", "Customer/C1/Account/A1"),
                List.of("insert", "Customer/C2/Account/A9"),
                List.of("insert", "Txn"),
                List.of("insert", "Txn"),
                List.of("insert", "Txn"),
                List.of("replace", "Customer/C1/Account/A1"));
        var ch = db.watch(Customer.any().accounts()).from("start").limit(100).send();
        eq(ch.changes().stream().map(Kyc::seen).toList(), expected, "changes");
        var last = ch.changes().get(5);
        eq(List.of(((Account) last.before()).status(), ((Account) last.after()).status()), List.of(AccountStatus.OPEN, AccountStatus.CLOSED), "the update");
        Txn first = (Txn) ch.changes().get(2).after();
        eq(List.of(first.amount().toPlainString(), first.seq()), List.of("-4.50", 1), "first txn");
        // Resumed from the batch's position: nothing new.
        eq(db.watch(Customer.any().accounts()).from(ch.position()).send().changes(), List.of(), "resumed");
        // The same records over the native protocol's stream, each with the same idempotency key.
        String[] hp = System.getenv("OLIVIADB_NATIVE_ADDR").split(":");
        try (NativeClient nat = NativeClient.connectTcp(hp[0], Integer.parseInt(hp[1]), "token", key)) {
            var rows = new BankNativeDb(nat);
            List<Change<AccountChange>> got = new ArrayList<>();
            try (var st = rows.watch(Customer.any().accounts()).from("start").stream()) {
                while (got.size() < 6 && st.hasNext()) {
                    got.add(st.next());
                }
            }
            eq(got.stream().map(Kyc::seen).toList(), expected, "streamed");
            eq(got.stream().map(Change::key).toList(), ch.changes().stream().map(Change::key).toList(), "keys");
            // A batch over the native protocol does not compile (BadWatch.java).
        }
        System.out.println("dsl Kyc.java: ok");
    }
}
