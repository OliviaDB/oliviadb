// SPDX-License-Identifier: Apache-2.0
// Code generated from the next version of bank.olv (Account with field 4 `memo`) against the
// server restarted with that version, whose accounts C1/A1 and C1/A2 were written under the older
// one: read by field number, the new field with its declared default (an empty string); an update
// writes the node back in the generated layout. The same as evolve.rs.
import com.oliviadb.client.NativeClient;
import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.dsl.Db;
import com.oliviadb.client.dsl.Path;
import com.oliviadb.gen.banknext.Account;
import com.oliviadb.gen.banknext.AccountStatus;
import com.oliviadb.gen.banknext.BankDb;
import com.oliviadb.gen.banknext.Customer;
import java.math.BigDecimal;
import java.net.URI;
import java.util.List;

public class Evolve {
    static void eq(Object a, Object b, String what) {
        if (!java.util.Objects.equals(a, b)) {
            throw new AssertionError(what + ": " + a + " != " + b);
        }
    }

    static String layout(Db db, String n) {
        return db.getUntyped(Path.root("Customer").key("C1").child("Account").key(n)).send().layout();
    }

    public static void main(String[] args) {
        String key = System.getenv("OLIVIADB_KEY");
        String[] hp = System.getenv("OLIVIADB_NATIVE_ADDR").split(":");
        try (NativeClient nat = NativeClient.connectTcp(hp[0], Integer.parseInt(hp[1]), "token", key)) {
            var http = new BankDb(OliviaDbClient.builder(URI.create(System.getenv("OLIVIADB_URL"))).apiKey(key).build());
            var rows = new BankDb(nat);
            if (layout(http, "A1").equals(BankDb.LAYOUTS.get("Customer/Account"))) {
                throw new AssertionError("A1 is stored with the older layout");
            }
            for (Db db : List.of(http, rows)) {
                Account a = db.get(Customer.key("C1").account("A1")).send();
                eq(List.of(a.number(), a.balance(), a.status(), a.memo()), List.of("A1", new BigDecimal("100.00"), AccountStatus.OPEN, ""), "A1");
                Customer c = db.get(Customer.key("C1")).tree().send();
                eq(c.accounts().stream().map(x -> x.number() + "/" + x.memo()).toList(), List.of("A1/", "A2/"), "tree");
            }
            // updateChecked over HTTP: read by the older layout, written back in the generated one.
            http.txn(t -> t.updateChecked(Customer.key("C1").account("A1"), a -> new Account(
                    a.number(), a.currency(), a.balance(), a.status(), "moved", a.txns(), a.path())));
            eq(layout(http, "A1"), BankDb.LAYOUTS.get("Customer/Account"), "A1 written back");
            // A patch over the native protocol, the same.
            rows.update(Customer.key("C1").account("A2"), a -> a.setMemo("n2"));
            eq(layout(rows, "A2"), BankDb.LAYOUTS.get("Customer/Account"), "A2 written back");
            for (Db db : List.of(http, rows)) {
                Customer c = db.get(Customer.key("C1")).tree().send();
                eq(c.accounts().stream().map(x -> x.number() + "/" + x.balance() + "/" + x.memo()).toList(),
                        List.of("A1/100.00/moved", "A2/0.00/n2"), "after");
            }
            // The same builder call compiles against both versions. A required field is never
            // filled with its type's default (OliviaDB/oliviadb#248): the call that sets every field
            // of the older version builds there, and is refused by the newer one for the added memo.
            var oldNew = com.oliviadb.gen.bank.Account.newNode("A-3")
                    .currency("EUR")
                    .balance(new BigDecimal("5.00"))
                    .status(com.oliviadb.gen.bank.AccountStatus.OPEN)
                    .build();
            eq(List.of(oldNew.number(), oldNew.currency(), oldNew.balance()),
                    List.of("A-3", "EUR", new BigDecimal("5.00")), "older builder");
            try {
                Account.newNode("A-3")
                        .currency("EUR")
                        .balance(new BigDecimal("5.00"))
                        .status(AccountStatus.OPEN)
                        .build();
                throw new AssertionError("the added memo was filled with a default");
            } catch (IllegalStateException e) {
                eq(e.getMessage(), "missing required field memo", "the missing field is named");
            }
            try {
                Account.newNode("A-3").currency("EUR").build();
                throw new AssertionError("required fields were filled with defaults");
            } catch (IllegalStateException e) {
                eq(e.getMessage(), "missing required fields balance, status, memo", "every missing field is named");
            }
            var nextNew = Account.newNode("A-3")
                    .currency("EUR")
                    .balance(new BigDecimal("5.00"))
                    .status(AccountStatus.OPEN)
                    .memo("")
                    .build();
            eq(List.of(nextNew.memo(), nextNew.balance(), nextNew.status()),
                    List.of("", new BigDecimal("5.00"), AccountStatus.OPEN), "next builder");
            try {
                com.oliviadb.gen.bank.Customer.newNode("C8").build();
                throw new AssertionError("an insert needs a chosen variant");
            } catch (IllegalStateException e) {
                if (!e.getMessage().contains("missing field kind")) {
                    throw e;
                }
            }
            // Old generated code on both transports, after the server widens the enum and
            // rewrites the accounts. The plan permits the addition without changing O or C.
            var oldHttp = new com.oliviadb.gen.bank.BankDb(OliviaDbClient.builder(
                    URI.create(System.getenv("OLIVIADB_URL"))).apiKey(key).build());
            var oldNative = new com.oliviadb.gen.bank.BankDb(nat);
            var oldCustomer = com.oliviadb.gen.bank.Customer.key("C1");
            for (var old : List.of(oldHttp, oldNative)) {
                eq(old.list(oldCustomer.accounts()).send().nodes().get(0).status().name(), "OPEN", "old model reads open");
            }
            http.update(Customer.key("C1").account("A2"), p -> p.setStatus(AccountStatus.FROZEN));
            for (var old : List.of(oldHttp, oldNative)) {
                eq(old.get(oldCustomer.account("A1")).send().status().name(), "OPEN", "other node still reads");
                try {
                    old.list(oldCustomer.accounts()).send();
                    throw new AssertionError("old model accepted frozen");
                } catch (com.oliviadb.client.dsl.SchemaMismatchException e) {
                    if (!e.getMessage().contains("Customer/Account.status") || !e.getMessage().contains("frozen")) {
                        throw e;
                    }
                }
            }
        }
        System.out.println("dsl Evolve.java: older versions read by field number, written back in the generated layout");
    }
}
