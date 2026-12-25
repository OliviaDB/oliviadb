// SPDX-License-Identifier: Apache-2.0
// The four tasks of spec/sdk-dsl.md section 5 on the whole-schema source set of bank.olv, over
// HTTP and over the native protocol, against the data tests/codegen_java.rs loads: the same tasks
// and hand-worked expectations as bank.rs.
import com.oliviadb.client.NativeClient;
import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.dsl.Db;
import com.oliviadb.client.dsl.LookupHit;
import com.oliviadb.client.dsl.Path;
import com.oliviadb.gen.bank.Account;
import com.oliviadb.gen.bank.AccountPath;
import com.oliviadb.gen.bank.AccountStatus;
import com.oliviadb.gen.bank.BankDb;
import com.oliviadb.gen.bank.Customer;
import com.oliviadb.gen.bank.CustomerKind;
import com.oliviadb.gen.bank.Index;
import java.math.BigDecimal;
import java.net.URI;
import java.time.LocalDate;
import java.util.List;
import java.util.Optional;

public class Bank {
    static void eq(Object a, Object b, String what) {
        if (!java.util.Objects.equals(a, b)) {
            throw new AssertionError(what + ": " + a + " != " + b);
        }
    }

    static Customer tasks(Db db) {
        // 1. A customer with all accounts, their transactions and the cards.
        Customer c = db.get(Customer.key("C1")).tree().send();
        // node() checks that the path names the model's own key (OliviaDB/oliviadb#343).
        eq(c.node().path().text(), "Customer/C1", "node path");
        try {
            Path.of("Customer/OTHER").requireKey("C1");
            throw new IllegalStateException("a path with another key was accepted");
        } catch (IllegalArgumentException expected) {
            // refused
        }
        eq(List.of(c.id(), c.name(), c.branch()), List.of("C1", "Ada Lovelace", "B1"), "customer");
        eq(c.kind(), new CustomerKind.Retail(LocalDate.of(1815, 12, 10)), "kind");
        eq(c.isTree(), true, "isTree");
        eq(c.accounts().stream().map(Account::number).toList(), List.of("A1", "A2"), "accounts");
        Account a1 = c.accounts().get(0);
        eq(List.of(a1.currency(), a1.status()), List.of("EUR", AccountStatus.OPEN), "A1");
        Account detached = new Account(a1.number(), a1.currency(), a1.balance(), a1.status(), a1.txns(), null);
        eq(detached, a1, "model equality ignores the path");
        eq(a1, detached, "model equality is symmetric");
        eq(detached, new Account(a1.number(), a1.currency(), a1.balance(), a1.status(), a1.txns()),
                "local constructor needs no path");
        eq(detached.hashCode(), a1.hashCode(), "equal models have equal hashes");
        eq(a1.node(), Customer.key("C1").account("A1"), "address of a read node");
        // The testers' three cases (OliviaDB/oliviadb#557): a copy that changes another field only, the
        // path another record was read with (the same number under another customer), a changed key.
        Account other = db.get(Customer.key("C5").account("A1")).send();
        for (Account wrong : List.of(
                new Account(a1.number(), "USD", a1.balance(), a1.status(), a1.txns(), a1.path()),
                new Account(a1.number(), a1.currency(), a1.balance(), a1.status(), a1.txns(), other.path()),
                new Account("A2", a1.currency(), a1.balance(), a1.status(), a1.txns(), a1.path()))) {
            try {
                wrong.node();
                throw new AssertionError("a model that was not read with its path was accepted: " + wrong);
            } catch (IllegalStateException refused) {
                // expected
            }
        }
        try {
            detached.node();
            throw new AssertionError("detached node() returned a path");
        } catch (IllegalStateException e) {
            eq(e.getMessage().contains("no path"), true, "detached node error identifies missing path");
        }
        // Newest first (posted desc); the two twins of T1 newest first too (spec/path-keys.md, twins under a desc key).
        eq(a1.txns().stream().map(t -> t.amount().toPlainString()).toList(), List.of("-12.00", "-3.00", "-4.50"), "amounts");
        eq(a1.txns().get(0).merchant().text(), "M2", "merchant");
        eq(c.cards().stream().map(k -> k.pan() + " " + k.account().text()).toList(), List.of("4111111111111111 A1"), "cards");
        // A node read leaves the child listings empty and says so.
        Customer n = db.get(Customer.key("C1")).send();
        eq(List.of(n.isTree(), n.accounts()), List.of(false, List.of()), "node read");
        // 2. A page of accounts after a key.
        var page = db.list(Customer.key("C1").accounts()).after("A1").limit(50).send();
        eq(page.nodes().stream().map(Account::number).toList(), List.of("A2"), "page");
        eq(page.next(), null, "next");
        // 4. The customer of a card through the unique index, and an untyped read.
        Optional<LookupHit<Customer>> owner = db.lookup(Index.cardByPan("4111111111111111")).send();
        eq(owner.map(h -> h.root().id()), Optional.of("C1"), "owner");
        eq(db.lookup(Index.cardByPan("0000")).send(), Optional.empty(), "no owner");
        // count and where on a listing; an index range: txn_by_merchant (merchant, posted desc), M1's two
        // entries then M2's one (the index is async: its entries appear after the maintenance pass).
        var txns = Customer.key("C1").account("A1").txns();
        eq(db.list(txns).count(), 3L, "count");
        eq(db.list(txns, w -> w.merchant(new com.oliviadb.client.dsl.Ref<>("M1"))).count(), 2L, "where count");
        var m2 = db.list(txns, w -> w.merchant(new com.oliviadb.client.dsl.Ref<>("M2"))).send();
        eq(m2.nodes().stream().map(t -> t.amount().toPlainString()).toList(), List.of("-12.00"), "where");
        for (int i = 0; i < 100 && db.range(Index.txnByMerchantRange(new com.oliviadb.client.dsl.Ref<>("M1"))).count() != 2; i++) {
            try {
                Thread.sleep(100);
            } catch (InterruptedException e) {
                throw new AssertionError(e);
            }
        }
        eq(db.range(Index.txnByMerchantRange(new com.oliviadb.client.dsl.Ref<>("M1"))).count(), 2L, "range count");
        var r1 = db.range(Index.txnByMerchantRange(new com.oliviadb.client.dsl.Ref<>("M1"))).limit(1).page();
        var r2 = db.range(Index.txnByMerchantRange(new com.oliviadb.client.dsl.Ref<>("M1"))).limit(1).afterNext(r1.next()).page();
        eq(List.of(r1.hits().size(), r2.hits().size(), !r1.hits().get(0).path().equals(r2.hits().get(0).path())), List.of(1, 1, true), "range pages");
        eq(db.range(Index.txnByMerchantRange(new com.oliviadb.client.dsl.Ref<>("M2"))).count(), 1L, "range M2");
        var any = db.getUntyped(Path.root("Customer").key("C1")).send();
        eq(List.of(any.type(), any.fields().path("name").asText()), List.of("Customer", "Ada Lovelace"), "untyped");
        return c;
    }

    static BigDecimal balance(Db db, String n) {
        return db.get(Customer.key("C1").account(n)).send().balance();
    }

    public static void main(String[] args) {
        String key = System.getenv("OLIVIADB_KEY");
        String[] hp = System.getenv("OLIVIADB_NATIVE_ADDR").split(":");
        var http = new BankDb(OliviaDbClient.builder(URI.create(System.getenv("OLIVIADB_URL"))).apiKey(key).build());
        try (NativeClient nat = NativeClient.connectTcp(hp[0], Integer.parseInt(hp[1]), "token", key)) {
            var rows = new BankDb(nat);
            // The same reads decoded from JSON (HTTP) and from rows (native) give equal models.
            eq(tasks(http), tasks(rows), "HTTP and native");
            // 3. A transfer between two accounts of the customer in one transaction, relative.
            for (Db db : List.of(http, rows)) {
                db.txn(t -> {
                    t.update(Customer.key("C1").account("A1"), a -> a.addBalance(new BigDecimal("-10.00")));
                    t.update(Customer.key("C1").account("A2"), a -> a.addBalance(new BigDecimal("10.00")));
                });
            }
            eq(List.of(balance(http, "A1"), balance(http, "A2")), List.of(new BigDecimal("80.00"), new BigDecimal("20.00")), "transfers");
            // A path the server gave as text (`existing`, a lookup hit) is the typed path again (#356); text
            // that names another type, or a listing, is refused.
            AccountPath again = AccountPath.fromText(Customer.key("C1").account("A1").path().text());
            eq(http.get(again).send().balance(), new BigDecimal("80.00"), "a path from its text");
            for (String wrong : List.of("Customer/C1", "Customer/C1/Account", "Customer/C1/Card/A1")) {
                try {
                    AccountPath.fromText(wrong);
                    throw new AssertionError(wrong);
                } catch (IllegalArgumentException refused) {
                    // expected
                }
            }
            // updateChecked: read, change, write back unchanged since the read. Another writer
            // changes the account between the first read and the commit: 412, the function runs again.
            int[] runs = {0};
            http.txn(t -> {
                runs[0]++;
                t.updateChecked(Customer.key("C1").account("A2"), a -> new Account(
                        a.number(), a.currency(), a.balance().add(new BigDecimal("1.00")), a.status(), a.txns(), a.path()));
                if (runs[0] == 1) {
                    rows.update(Customer.key("C1").account("A2"), a -> a.addBalance(new BigDecimal("5.00")));
                }
            });
            eq(runs[0], 2, "runs");
            // 20.00 + 5.00 by the other writer, then + 1.00 once.
            eq(balance(http, "A2"), new BigDecimal("26.00"), "after updateChecked");
            // A transfer between two customers in one transaction (profile ops: txn scope
            // cross), over each transport: 26.00 - 2 x 6.00 on C1's A2, 2 x 6.00 on C5's A5.
            for (Db db : List.of(http, rows)) {
                db.txn(t -> {
                    t.update(Customer.key("C1").account("A2"), a -> a.addBalance(new BigDecimal("-6.00")));
                    t.update(Customer.key("C5").account("A5"), a -> a.addBalance(new BigDecimal("6.00")));
                });
            }
            eq(List.of(balance(http, "A2"), http.get(Customer.key("C5").account("A5")).send().balance()),
                    List.of(new BigDecimal("14.00"), new BigDecimal("12.00")), "after the transfers between customers");
        }
        System.out.println("dsl Bank.java: all tasks passed over HTTP and the native protocol");
    }
}
