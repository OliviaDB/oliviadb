// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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
            if (layout(http, "A1").equals(Account.TYPE.layout())) {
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
                    a.number(), a.currency(), a.balance(), a.status(), "moved", a.txns(), a.isTree())));
            eq(layout(http, "A1"), Account.TYPE.layout(), "A1 written back");
            // A patch over the native protocol, the same.
            rows.update(Customer.key("C1").account("A2"), a -> a.setMemo("n2"));
            eq(layout(rows, "A2"), Account.TYPE.layout(), "A2 written back");
            for (Db db : List.of(http, rows)) {
                Customer c = db.get(Customer.key("C1")).tree().send();
                eq(c.accounts().stream().map(x -> x.number() + "/" + x.balance() + "/" + x.memo()).toList(),
                        List.of("A1/100.00/moved", "A2/0.00/n2"), "after");
            }
        }
        System.out.println("dsl Evolve.java: older versions read by field number, written back in the generated layout");
    }
}
